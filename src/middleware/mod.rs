//! Visitor tracking, the counterpart of laravel-client's `CheckTracking`: the middleware appended
//! to the configured middleware groups, bot and skip-hint filtering, the beacon route, and the
//! hook for page views. Session logins are detected by `tracking::remember_session_user` and sent
//! from here when both run.

pub(crate) mod beacon;
mod ip;
pub(crate) mod skip_rules;

use std::borrow::Cow;

use laravel::config::Section;
use laravel::container::Registrar;
use laravel::http::{HeaderMap, Method, Next, Request, Response, middleware};
use laravel::session::Session;
use laravel::str::Str;
use laravel::time::ZonedDateTime;
use serde_json::{Value, json};

use self::beacon::BeaconContext;
use crate::config::Config;
use crate::limits;
use crate::rules::{host, page_path, page_view, visitor_hash};
use crate::visit::{self, Storage, Stored, TrackingData};

pub(crate) fn register(app: &mut Registrar) {
    let config = app.config().section::<Config>().clone();

    for group in &unique(&config.middleware_groups) {
        match group.as_str() {
            "web" => {
                app.middleware().web(|web| {
                    web.append(check_tracking);
                });
            }
            "api" => {
                if config.tracking_storage == crate::config::TrackingStorage::Session {
                    tracing::warn!(
                        "[simplestats] middleware_groups includes 'api' but tracking_storage is 'session'. API requests have no session, so the tracking middleware skips them. Set tracking_storage to 'cache' for headless/SPA setups."
                    );
                }

                app.middleware().api(|api| {
                    api.append(check_tracking);
                });
            }
            other => tracing::warn!(
                "[simplestats] Unknown middleware group '{other}' in middleware_groups, only 'web' and 'api' exist."
            ),
        }
    }

    if config.beacon.enabled && beacon::path(&config).is_empty() {
        tracing::warn!(
            "[simplestats] beacon.enabled is true but beacon.path is empty, so no beacon route was registered. Set a path like \"assets/v\"."
        );
    }

    beacon::register(app, &config);
}

/// Appending the middleware twice to a group would track every visitor twice.
fn unique(groups: &[String]) -> Vec<String> {
    let mut unique: Vec<String> = Vec::with_capacity(groups.len());

    for group in groups {
        if !unique.contains(group) {
            unique.push(group.clone());
        }
    }

    unique
}

/// What the middleware needs from the request, taken before `next.run()` consumes it.
pub(crate) struct RequestInfo {
    pub method: Method,
    pub path: String,
    pub host: String,
    pub query: Vec<(String, String)>,
    pub headers: HeaderMap,
    pub has_session_cookie: bool,
}

impl RequestInfo {
    fn of(request: &Request, session: Option<&Session>) -> Self {
        let cookie_name = laravel::config().session.cookie.clone();

        Self {
            method: request.method().clone(),
            path: request.path().to_owned(),
            host: request.host(),
            query: request.uri().query().map(query_pairs).unwrap_or_default(),
            headers: request.headers().clone(),
            has_session_cookie: session.is_some() && request.cookie(&cookie_name).is_some(),
        }
    }

    /// Header bytes outside visible ASCII (obs-text, often Latin-1 in user agents and referers)
    /// are replaced instead of losing the whole header.
    pub(crate) fn header(&self, name: &str) -> Option<Cow<'_, str>> {
        self.headers
            .get(name)
            .map(|value| String::from_utf8_lossy(value.as_bytes()))
    }

    /// A query value as Laravel's `input()` sees it: the last one of a repeated name, an empty
    /// string as missing.
    fn input(&self, name: &str) -> Option<&str> {
        last_value(&self.query, name)
    }

    /// `page` is also the pagination parameter (`?page=2`), so only a path counts.
    fn forwarded_page(&self) -> Option<Cow<'_, str>> {
        self.input("page")
            .filter(|page| page.starts_with('/'))
            .map(Cow::Borrowed)
            .or_else(|| self.header("x-page").filter(|page| !page.is_empty()))
    }

    /// The entry page: a forwarded page, else the page embedding the beacon (which itself is
    /// never an entry page), else the request path.
    fn page(&self, beacon: Option<&BeaconContext>) -> Option<String> {
        if let Some(page) = self.forwarded_page() {
            return Some(page.into_owned());
        }

        match beacon {
            Some(beacon) => beacon.page.clone(),
            None => Some(self.path.clone()),
        }
    }
}

pub(crate) fn query_pairs(query: &str) -> Vec<(String, String)> {
    form_urlencoded::parse(query.as_bytes())
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect()
}

fn last_value<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .filter(|value| !value.is_empty())
}

#[middleware]
pub async fn check_tracking(config: Section<Config>, request: Request, next: Next) -> Response {
    // Captured once, so the visitor day is the one the hash was built with.
    let request_time = laravel::now();
    let day = request_time.strftime("%Y-%m-%d").to_string();

    let session = request.session().ok().cloned();
    let info = RequestInfo::of(&request, session.as_ref());
    let ip = ip::resolve(request.ip(), &info.headers);
    let user_agent = info.header("user-agent").map(Cow::into_owned);

    let salt = laravel::config().app.key.clone().unwrap_or_default();
    let visitor_hash = visitor_hash::make(Some(&ip), user_agent.as_deref(), &day, &salt);

    let storage = Storage::new(config.tracking_storage, session.clone());
    let own_domains = own_domains(&config);
    let beacon = beacon::context(&info, &config, &own_domains);

    let context_hash = context_hash(&storage, &visitor_hash).await;

    let tracking = Tracking {
        config: &config,
        info: &info,
        storage: &storage,
        beacon: beacon.as_ref(),
        own_domains: &own_domains,
        ip: &ip,
        user_agent: user_agent.as_deref(),
        visitor_hash: &visitor_hash,
    };

    let mut skipped = false;
    let mut payload = None;

    if tracking.should_track().await {
        if tracking.has_skipped_referer().await {
            // Handled but without an anchor, so the visitor's next requests (same hash, no
            // external referer anymore) stay untracked and count no page views.
            storage.put(&visitor_hash, &Stored::skipped()).await;
            skipped = true;
        } else {
            ip::warn_about_private_ip(&ip);
            payload = Some(tracking.start_visit(&request_time, &day).await);
        }
    }

    let tracks_visitor = payload.is_some();

    // The payload stays pending in the request scope: a registration, login or payment tracked
    // by the handler queues it before its own job, otherwise the backend would process that
    // event before its visitor and could not link them.
    visit::scope(context_hash.clone(), session.clone(), payload, async {
        let response = next.run(request).await;
        let status = response.status().as_u16();

        // Unless the handler already sent it, never for error pages, otherwise a person landing
        // on one would be skipped for the rest of the day.
        if tracks_visitor && status >= 400 && visit::take_pending_visitor().is_some() {
            storage.forget(&visitor_hash).await;
        }

        if !skipped {
            tracking
                .observe_page_view(status, response.headers().clone(), &request_time, &day)
                .await;
        }

        let visitor = visit::take_pending_visitor();
        let login = visit::take_pending_login();

        if visitor.is_some() || login.is_some() {
            crate::tracking::after_response(send_after_response(context_hash, session, visitor, login)).await;
        }

        response
    })
    .await
}

/// One task for both keeps the visitor ahead of the login, so the backend can link them.
async fn send_after_response(
    context_hash: String,
    session: Option<Session>,
    visitor: Option<Value>,
    login: Option<String>,
) {
    visit::scope(context_hash, session, visitor, async move {
        crate::tracking::flush_pending_visitor().await;

        if let Some(user_id) = login {
            crate::tracking::logins::track_session_login(&user_id).await;
        }
    })
    .await;
}

struct Tracking<'a> {
    config: &'a Config,
    info: &'a RequestInfo,
    storage: &'a Storage,
    beacon: Option<&'a BeaconContext>,
    own_domains: &'a [String],
    ip: &'a str,
    user_agent: Option<&'a str>,
    visitor_hash: &'a str,
}

impl Tracking<'_> {
    /// laravel-client's `doTracking()`, with the cheap checks first and the bot detector last.
    async fn should_track(&self) -> bool {
        self.info.method == Method::GET
            && !self.storage.lacks_session()
            && !self.beacon.is_some_and(|beacon| beacon.hotlinked)
            && !self.in_except(self.info.page(self.beacon).as_deref())
            && !ip::is_blocked(self.ip, &self.config.blocked_ips)
            && !page_view::is_speculative(&self.info.headers)
            && !self.is_unforwarded_background_request()
            && self.user_agent.is_some()
            && !page_view::has_inconsistent_browser_headers(self.user_agent, &self.info.headers)
            && !self.storage.has(self.visitor_hash).await
            && !is_bot(self.user_agent).await
    }

    /// With the beacon enabled, a browser fetch or XHR (often an SPA's "who is logged in?" call
    /// that arrives before the beacon's first ping) only starts a visit when it forwards the
    /// page, otherwise it would take the entry page and the campaign parameters away.
    fn is_unforwarded_background_request(&self) -> bool {
        self.beacon.is_none()
            && self.config.beacon.enabled
            && self.info.header("sec-fetch-dest").as_deref() == Some("empty")
            && self.info.forwarded_page().is_none()
    }

    /// Beacon and forwarded requests stand in for their page, so an excluded page must not be
    /// counted through them either.
    fn in_except(&self, page: Option<&str>) -> bool {
        let request_path = match_path(&self.info.path);
        let page_path = page.map(|page| match_path(without_query(page)));

        self.config.except.iter().any(|pattern| {
            let pattern = if pattern == "/" {
                pattern.as_str()
            } else {
                pattern.trim_matches('/')
            };

            request_path.resembles(pattern) || page_path.as_deref().is_some_and(|page| page.resembles(pattern))
        })
    }

    async fn has_skipped_referer(&self) -> bool {
        skip_rules::should_skip("referer", self.referer().as_deref()).await
    }

    fn referer(&self) -> Option<String> {
        let raw = self
            .info
            .input("document_referer")
            .map(Cow::Borrowed)
            .or_else(|| self.info.header("x-document-referer"))
            .or_else(|| self.info.header("referer"));
        let referer = host::extract(raw.as_deref());

        (!referer.is_empty() && !host::is_own(Some(&referer), self.own_domains)).then_some(referer)
    }

    /// Per tracking code the first non-empty parameter wins, read from the query, an `X-<param>`
    /// header, or the query of the page embedding the beacon.
    fn tracking_code(&self, params: &[String]) -> Option<String> {
        params.iter().find_map(|param| {
            let header = format!("x-{}", param.to_lowercase().replace('_', "-"));
            let value = self
                .info
                .input(param)
                .map(Cow::Borrowed)
                .or_else(|| self.info.header(&header).filter(|value| !value.is_empty()))
                .or_else(|| {
                    self.beacon
                        .and_then(|beacon| last_value(&beacon.query, param))
                        .map(Cow::Borrowed)
                })?;

            (value != "0").then(|| value.into_owned())
        })
    }

    /// Stores the attribution for the day and returns the visitor payload to send once the
    /// response turned out fine.
    async fn start_visit(&self, request_time: &ZonedDateTime, day: &str) -> Value {
        let codes = &self.config.tracking_codes;
        let code = |name: &str| codes.get(name).and_then(|params| self.tracking_code(params));

        let properties = crate::tracking::properties::resolve_visitor_properties(&self.info.headers).await;

        let data = TrackingData {
            ip: Some(self.ip.to_owned()),
            user_agent: self.user_agent.map(php_urlencode),
            referer: self.referer().map(limits::cap),
            source: code("source").map(limits::cap),
            medium: code("medium").map(limits::cap),
            campaign: code("campaign").map(limits::cap),
            term: code("term").map(limits::cap),
            content: code("content").map(limits::cap),
            page: self.info.page(self.beacon).map(limits::cap),
            properties: Some(limits::cap_properties(properties)),
        };

        let stored = Stored {
            data,
            anchor_hash: Some(self.visitor_hash.to_owned()),
            anchor_day: Some(day.to_owned()),
            skipped: false,
        };

        self.storage.put(self.visitor_hash, &stored).await;

        visitor_payload(self.visitor_hash, &stored.data, request_time)
    }

    /// Page views only count on the day of the visitor event and always carry its hash, so the
    /// API can match them. Never tracked visitors have no anchor and therefore no views.
    async fn observe_page_view(
        &self,
        status: u16,
        response_headers: HeaderMap,
        request_time: &ZonedDateTime,
        day: &str,
    ) {
        if !self.config.page_views.enabled || self.beacon.is_some_and(|beacon| beacon.hotlinked) {
            return;
        }

        let Some(page) = view_page(self.info.page(self.beacon).as_deref()) else {
            return;
        };

        // A ping (beacon or forwarded page) reports a view of another page, so its own response
        // (pixel, JSON, 204) says nothing and is not inspected.
        let is_ping = self.beacon.is_some() || self.info.forwarded_page().is_some();

        let qualifies = if is_ping {
            crate::page_views::qualifies_ping(&self.info.method, &self.info.headers, &page, status)
        } else {
            crate::page_views::qualifies(&self.info.method, &self.info.headers, &page, status, &response_headers)
        };

        if !qualifies {
            return;
        }

        let anchor = self.storage.get(self.visitor_hash).await;

        if let Some(anchor_hash) = anchor.as_ref().and_then(|stored| stored.anchor_on(day)) {
            crate::page_views::record(anchor_hash, &page, request_time.timestamp().as_second()).await;
        }
    }
}

fn own_domains(config: &Config) -> Vec<String> {
    let mut domains = vec![laravel::config().app.url.clone()];
    domains.extend(config.own_domains.iter().cloned());
    domains
}

/// In session mode, registrations, events and payments should reference the hash the visitor
/// event was sent with, also after midnight or an IP change. The cache is keyed by the computed
/// hash, so both are always equal there.
async fn context_hash(storage: &Storage, visitor_hash: &str) -> String {
    if storage.is_cache() {
        return visitor_hash.to_owned();
    }

    storage
        .get(visitor_hash)
        .await
        .and_then(|stored| stored.anchor_hash)
        .filter(|hash| !hash.is_empty())
        .unwrap_or_else(|| visitor_hash.to_owned())
}

/// The detector is CPU heavy on its first use, so it runs off the async workers.
async fn is_bot(user_agent: Option<&str>) -> bool {
    #[cfg(feature = "bot-detection")]
    {
        if user_agent.is_some_and(crate::rules::bot::is_oversized) {
            return true;
        }

        let user_agent = user_agent.map(str::to_owned);

        laravel::task::spawn_blocking(move || crate::rules::bot::is_bot(user_agent.as_deref()))
            .await
            .unwrap_or(true)
    }

    #[cfg(not(feature = "bot-detection"))]
    crate::rules::bot::is_bot(user_agent)
}

/// A forwarded page may carry a query or fragment, which must not decide the extension check or
/// the `except` match.
fn view_page(page: Option<&str>) -> Option<String> {
    page_path::normalize(page.map(without_query))
}

fn without_query(page: &str) -> &str {
    page.split(['?', '#']).next().unwrap_or_default()
}

/// A path the way Laravel's `Request::is()` compares it: decoded, without outer slashes, `/`
/// for the root.
fn match_path(path: &str) -> String {
    let trimmed = path.trim_matches('/');

    if trimmed.is_empty() {
        return "/".to_owned();
    }

    percent_encoding::percent_decode_str(trimmed)
        .decode_utf8_lossy()
        .into_owned()
}

/// PHP's `urlencode()`, which the other clients apply to the user agent before sending it.
fn php_urlencode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());

    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => encoded.push(byte as char),
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }

    encoded
}

fn visitor_payload(visitor_hash: &str, data: &TrackingData, time: &ZonedDateTime) -> Value {
    json!({
        "visitor_hash": visitor_hash,
        "ip": data.ip,
        "user_agent": data.user_agent,
        "track_referer": data.referer,
        "track_source": data.source,
        "track_medium": data.medium,
        "track_campaign": data.campaign,
        "track_term": data.term,
        "track_content": data.content,
        "page_entry": data.page,
        "properties": data.properties.clone().unwrap_or_default(),
        "time": visit::format_time(time),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_php_urlencode() {
        assert_eq!(
            php_urlencode("Mozilla/5.0 (X11; Linux x86_64) *~"),
            "Mozilla%2F5.0+%28X11%3B+Linux+x86_64%29+%2A%7E"
        );
    }

    #[test]
    fn appends_to_each_group_once() {
        let groups = ["web", "api", "web", "web", "api"].map(str::to_owned);

        assert_eq!(unique(&groups), ["web", "api"]);
    }

    #[test]
    fn reads_headers_with_bytes_outside_ascii() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "user-agent",
            laravel::http::HeaderValue::from_bytes(b"Mozilla/5.0 (Linux; Android 13; Gr\xe4t)").unwrap(),
        );
        let info = RequestInfo {
            method: Method::GET,
            path: "/".to_owned(),
            host: "my-app.test".to_owned(),
            query: Vec::new(),
            headers,
            has_session_cookie: false,
        };

        assert_eq!(
            info.header("user-agent").as_deref(),
            Some("Mozilla/5.0 (Linux; Android 13; Gr\u{fffd}t)")
        );
    }

    #[test]
    fn judges_forwarded_pages_without_query_and_fragment() {
        assert_eq!(view_page(Some("/pricing?file=report.pdf")).as_deref(), Some("/pricing"));
        assert_eq!(view_page(Some("/docs/#install")).as_deref(), Some("/docs"));
        assert_eq!(view_page(Some("/report.pdf?download=1")), None);
    }

    #[test]
    fn compares_paths_like_request_is() {
        assert_eq!(match_path("/"), "/");
        assert_eq!(match_path(""), "/");
        assert_eq!(match_path("/admin/users/"), "admin/users");
        assert_eq!(match_path("/caf%C3%A9"), "café");
    }

    #[test]
    fn reads_the_last_non_empty_query_value() {
        let pairs = query_pairs("utm_source=a&utm_source=b&empty=&page%5Bnumber%5D=2");

        assert_eq!(last_value(&pairs, "utm_source"), Some("b"));
        assert_eq!(last_value(&pairs, "empty"), None);
        assert_eq!(last_value(&pairs, "page"), None);
    }
}
