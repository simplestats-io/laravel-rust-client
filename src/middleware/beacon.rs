//! The beacon: a 1x1 pixel for pages that never reach the app (static caches, marketing sites,
//! SPAs on another domain) and a script next to it that requests the pixel on every navigation.
//! The visit itself is tracked by the middleware, which recognizes the pixel's path.

use laravel::container::Registrar;
use laravel::http::Response;
use laravel::routing::Router;

use super::RequestInfo;
use crate::config::Config;
use crate::rules::host;

const PIXEL: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff,
    0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02,
    0x01, 0x44, 0x00, 0x3b,
];

const SCRIPT: &str = include_str!("beacon.js");

/// The configured path without slashes, empty when none is set.
pub(crate) fn path(config: &Config) -> String {
    config.beacon.path.trim_matches('/').to_owned()
}

/// Registers the pixel in the first configured middleware group (it only works with the tracking
/// middleware on it) and the script outside of any group (loading it must never count as a visit).
pub(crate) fn register(app: &mut Registrar, config: &Config) {
    let path = path(config);

    if !config.beacon.enabled || path.is_empty() {
        return;
    }

    let pixel_path = format!("/{path}");
    let script_path = format!("/{path}.js");

    match config.middleware_groups.first().map(String::as_str) {
        Some("api") => {
            // The api group is prefixed with `/api`; the beacon keeps its plain path instead and
            // gets the tracking middleware directly (the framework's api group is empty).
            app.routing().routes(move |route: &mut Router| {
                route.get(&pixel_path, pixel).middleware(super::check_tracking);
            });
        }
        _ => {
            app.routing().web(move |route: &mut Router| {
                route.get(&pixel_path, pixel);
            });
        }
    }

    app.routing().routes(move |route: &mut Router| {
        route.get(&script_path, script);
    });
}

pub async fn pixel() -> Response {
    Response::new(PIXEL).with_headers([("content-type", "image/gif"), ("cache-control", "no-store")])
}

/// The fallback endpoint comes from `APP_URL`, never from the request's Host header: the script
/// is publicly cacheable, so one forged request could point every visitor's pings elsewhere.
pub async fn script(config: laravel::config::Section<Config>) -> Response {
    let app_url = laravel::config().app.url.clone();
    let endpoint = format!("{}/{}", app_url.trim_end_matches('/'), path(&config));
    let fallback = serde_json::to_string(&endpoint).unwrap_or_else(|_| "\"\"".to_owned());

    Response::new(SCRIPT.replace("__FALLBACK_ENDPOINT__", &fallback)).with_headers([
        ("content-type", "application/javascript; charset=utf-8"),
        ("cache-control", "public, max-age=3600"),
    ])
}

/// What a request to the pixel tells about the page it was embedded in.
#[derive(Debug, Default)]
pub(crate) struct BeaconContext {
    /// The embedding page, from the Referer (a same-origin referer carries the full url).
    pub page: Option<String>,
    /// The embedding page's query, the source of tracking codes without any JavaScript.
    pub query: Vec<(String, String)>,
    /// Embedded on a foreign site: the request must not count at all.
    pub hotlinked: bool,
}

pub(crate) fn context(info: &RequestInfo, config: &Config, own_domains: &[String]) -> Option<BeaconContext> {
    if !config.beacon.enabled {
        return None;
    }

    let path = path(config);

    if path.is_empty() || info.path.trim_matches('/') != path {
        return None;
    }

    let referer = info.header("referer").unwrap_or_default();
    let referer = referer.as_ref();

    // A missing referer still is a page view, only of an unknown page. A cross-site request
    // without one cannot be verified, counting it would let any site embed the pixel.
    if referer.is_empty() {
        return Some(BeaconContext {
            hotlinked: info.header("sec-fetch-site").as_deref() == Some("cross-site"),
            ..BeaconContext::default()
        });
    }

    if !host::is_own(Some(referer), own_domains) || is_cookieless_cross_site_session(info, config, referer) {
        return Some(BeaconContext {
            hotlinked: true,
            ..BeaconContext::default()
        });
    }

    let parsed = url::Url::parse(referer).ok();

    Some(BeaconContext {
        page: referer_path(referer),
        query: parsed
            .as_ref()
            .and_then(url::Url::query)
            .map(super::query_pairs)
            .unwrap_or_default(),
        hotlinked: false,
    })
}

/// The referer's path as PHP's `parse_url` gives it: raw (no dot segments resolved, no
/// re-encoding) and `None` when the url has none, as in `https://app.test`.
fn referer_path(referer: &str) -> Option<String> {
    let without_query = referer.split(['?', '#']).next().unwrap_or_default();
    let after_authority = match without_query.split_once("://") {
        Some((_, rest)) => &rest[rest.find('/')?..],
        None => without_query,
    };

    (!after_authority.is_empty()).then(|| after_authority.to_owned())
}

/// A site on another registrable domain never sends the app's session cookie, so in session
/// mode every ping would start a fresh session and count as a new visitor. Dropping those
/// undercounts instead, until `tracking_storage` is switched to cache.
fn is_cookieless_cross_site_session(info: &RequestInfo, config: &Config, referer: &str) -> bool {
    config.tracking_storage != crate::config::TrackingStorage::Cache
        && is_cross_site(info, referer)
        && !info.has_session_cookie
}

/// Browsers without Sec-Fetch-Site fall back to comparing hosts, which also treats sibling
/// subdomains as cross-site and only costs their first, still cookieless ping.
fn is_cross_site(info: &RequestInfo, referer: &str) -> bool {
    match info.header("sec-fetch-site").as_deref() {
        Some(site) => site == "cross-site",
        None => host::extract(Some(referer)) != host::extract(Some(&info.host)),
    }
}

#[cfg(test)]
mod tests {
    use laravel::http::{HeaderMap, HeaderValue, Method};

    use super::*;

    fn info(sec_fetch_site: Option<&'static str>) -> RequestInfo {
        let mut headers = HeaderMap::new();

        if let Some(site) = sec_fetch_site {
            headers.insert("sec-fetch-site", HeaderValue::from_static(site));
        }

        RequestInfo {
            method: Method::GET,
            path: "/assets/v".to_owned(),
            host: "www.my-app.test".to_owned(),
            query: Vec::new(),
            headers,
            has_session_cookie: false,
        }
    }

    #[test]
    fn reads_the_referer_path_like_php() {
        assert_eq!(referer_path("https://app.test"), None);
        assert_eq!(referer_path("https://app.test?utm_source=x"), None);
        assert_eq!(referer_path("https://app.test/"), Some("/".to_owned()));
        assert_eq!(
            referer_path("https://app.test/a/../b%2F?x=1#top"),
            Some("/a/../b%2F".to_owned())
        );
    }

    #[test]
    fn compares_hosts_when_the_browser_sends_no_fetch_metadata() {
        assert!(is_cross_site(&info(None), "https://marketing.test/"));
        assert!(is_cross_site(&info(None), "https://docs.my-app.test/"));
        assert!(!is_cross_site(&info(None), "https://my-app.test/pricing"));
        assert!(is_cross_site(&info(Some("cross-site")), "https://my-app.test/"));
        assert!(!is_cross_site(&info(Some("same-site")), "https://marketing.test/"));
    }
}
