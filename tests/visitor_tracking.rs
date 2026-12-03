mod common;

use laravel::config::Config as AppConfig;
use laravel::http::Response;
use laravel::http::client;
use laravel::queue::{self, QueueFake};
use laravel::routing::Routing;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use simplestats::api::Endpoint;
use simplestats::jobs::SendApiRequest;
use simplestats::rules::visitor_hash;
use simplestats::visit;

const CHROME: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/129.0.0.0 Safari/537.36";
const SAFARI: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15";
const PUBLIC_IP: [u8; 4] = [8, 8, 8, 8];

fn routes(routing: &mut Routing, _: &AppConfig) {
    routing.web(|route| {
        route.get("/test", ok);
        route.get("/blog", ok);
        route.get("/pricing", ok);
        route.get("/admin/users", ok);
        route.get("/missing", missing);
        route.get("/visit", current_visit);
    });
    routing.api(|route| {
        route.get("/ping", ok);
    });
}

pub async fn ok() -> &'static str {
    "ok"
}

pub async fn missing() -> Response {
    Response::new("gone").with_status(404)
}

pub async fn current_visit() -> String {
    let hash = visit::current_visitor_hash();
    let data = match &hash {
        Some(hash) => visit::tracking_data(hash).await,
        None => None,
    };

    json!({ "hash": hash, "source": data.and_then(|data| data.source) }).to_string()
}

fn cache_app() -> Application {
    common::configure()
        .with_envs([
            ("SIMPLESTATS_TRACKING_STORAGE", "cache"),
            ("APP_URL", "https://my-app.test"),
        ])
        .with_routing(routes)
        .create()
}

fn api_session_app() -> Application {
    common::configure()
        .with_envs([
            ("APP_URL", "https://my-app.test"),
            ("SIMPLESTATS_MIDDLEWARE_GROUPS", "api"),
        ])
        .with_routing(routes)
        .create()
}

fn session_app() -> Application {
    common::configure()
        .with_env("APP_URL", "https://my-app.test")
        .with_routing(routes)
        .create()
}

fn visitors(queue: &QueueFake) -> Vec<Value> {
    queue
        .pushed::<SendApiRequest>()
        .iter()
        .filter(|pushed| pushed.job().endpoint == Endpoint::Visitor)
        .map(|pushed| pushed.job().payload.clone())
        .collect()
}

fn only_visitor(queue: &QueueFake) -> Value {
    let visitors = visitors(queue);
    assert_eq!(visitors.len(), 1, "expected exactly one visitor, got {visitors:?}");
    visitors.into_iter().next().unwrap()
}

/// A browser-like page request from a public IP.
async fn visit(app: &Application, uri: &str, headers: &[(&str, &str)]) -> TestResponse {
    let mut request = app
        .get(uri)
        .with_ip(PUBLIC_IP)
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate");

    for (name, value) in headers {
        request = request.header(name, value);
    }

    request.await
}

#[laravel::test(app = cache_app)]
async fn sends_the_visitor_payload(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    visit(
        &app,
        "/test?utm_source=newsletter&utm_medium=email&utm_campaign=spring&utm_term=seo&utm_content=hero",
        &[("referer", "https://www.google.com/search?q=x")],
    )
    .await
    .assert_ok();

    let payload = only_visitor(&queue);
    let app_config = laravel::config();
    let day = laravel::now().strftime("%Y-%m-%d").to_string();
    let expected_hash = visitor_hash::make(
        Some("8.8.8.8"),
        Some(CHROME),
        &day,
        app_config.app.key.as_deref().unwrap(),
    );

    assert_eq!(payload["visitor_hash"], expected_hash);
    assert_eq!(payload["ip"], "8.8.8.8");
    assert_eq!(
        payload["user_agent"],
        "Mozilla%2F5.0+%28Macintosh%3B+Intel+Mac+OS+X+10_15_7%29+AppleWebKit%2F537.36+%28KHTML%2C+like+Gecko%29+Chrome%2F129.0.0.0+Safari%2F537.36"
    );
    assert_eq!(payload["track_referer"], "google.com");
    assert_eq!(payload["track_source"], "newsletter");
    assert_eq!(payload["track_medium"], "email");
    assert_eq!(payload["track_campaign"], "spring");
    assert_eq!(payload["track_term"], "seo");
    assert_eq!(payload["track_content"], "hero");
    assert_eq!(payload["page_entry"], "/test");
    assert_eq!(payload["properties"], json!({}));

    let time = payload["time"].as_str().unwrap();
    assert!(
        time.starts_with(&day) && time.ends_with(" +00:00") && time.len() == 26,
        "{time}"
    );
}

#[laravel::test(app = cache_app)]
async fn handles_referers(app: Application) {
    let cases = [
        ("https://fake.test", Some("fake.test")),
        ("https://www.fake.test", Some("fake.test")),
        ("www.fake.test", Some("fake.test")),
        ("fake.test", Some("fake.test")),
        ("https://my-app.test/login", None),
        ("https://app.test", Some("app.test")),
        ("https://account.my-app.test", Some("account.my-app.test")),
    ];

    for (index, (referer, expected)) in cases.into_iter().enumerate() {
        let queue = queue::fake().only::<SendApiRequest>();
        let ip = [8, 8, 4, u8::try_from(index).unwrap()];

        app.get("/test")
            .with_ip(ip)
            .header("user-agent", CHROME)
            .header("sec-fetch-mode", "navigate")
            .header("referer", referer)
            .await
            .assert_ok();

        assert_eq!(only_visitor(&queue)["track_referer"].as_str(), expected, "{referer}");
    }
}

#[laravel::test(app = cache_app)]
async fn prefers_the_forwarded_document_referer(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();
    visit(
        &app,
        "/test",
        &[
            ("referer", "https://wrong.test"),
            ("x-document-referer", "https://google.com"),
        ],
    )
    .await;
    assert_eq!(only_visitor(&queue)["track_referer"], "google.com");

    let queue = queue::fake().only::<SendApiRequest>();
    app.get("/test?document_referer=https%3A%2F%2Fduckduckgo.com")
        .with_ip([8, 8, 4, 4])
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate")
        .await;
    assert_eq!(only_visitor(&queue)["track_referer"], "duckduckgo.com");

    let queue = queue::fake().only::<SendApiRequest>();
    app.get("/test?document_referer=https%3A%2F%2Fmy-app.test%2Flogin")
        .with_ip([8, 8, 4, 5])
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate")
        .await;
    assert_eq!(only_visitor(&queue)["track_referer"], Value::Null);
}

#[laravel::test(app = cache_app)]
async fn never_reads_the_referer_from_the_query(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    visit(
        &app,
        "/test?referer=newsletter&referrer=https%3A%2F%2Fnews.ycombinator.com",
        &[],
    )
    .await;

    let payload = only_visitor(&queue);
    assert_eq!(payload["track_source"], Value::Null);
    assert_eq!(payload["track_referer"], Value::Null);
}

#[laravel::test(app = cache_app)]
async fn keeps_ref_as_a_source(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    visit(&app, "/test?ref=newsletter", &[]).await;

    let payload = only_visitor(&queue);
    assert_eq!(payload["track_source"], "newsletter");
    assert_eq!(payload["track_referer"], Value::Null);
}

#[laravel::test(app = cache_app)]
async fn reads_tracking_codes_from_headers(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    visit(
        &app,
        "/test",
        &[("x-utm-source", "twitter"), ("x-utm-campaign", "launch")],
    )
    .await;

    let payload = only_visitor(&queue);
    assert_eq!(payload["track_source"], "twitter");
    assert_eq!(payload["track_campaign"], "launch");
}

#[laravel::test(app = cache_app)]
async fn reads_the_entry_page_from_a_forwarded_page(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();
    visit(&app, "/test", &[("x-page", "/landing")]).await;
    assert_eq!(only_visitor(&queue)["page_entry"], "/landing");

    let queue = queue::fake().only::<SendApiRequest>();
    app.get("/test?page=/pricing")
        .with_ip([9, 9, 9, 9])
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate")
        .await;
    assert_eq!(only_visitor(&queue)["page_entry"], "/pricing");
}

/// Four bytes per character, encoded for the query.
fn long_value(characters: usize) -> String {
    "%F0%9F%98%80".repeat(characters)
}

#[laravel::test(app = session_app)]
async fn caps_long_values_from_the_query(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();
    let value = long_value(300);
    let query = [
        "utm_source",
        "utm_medium",
        "utm_campaign",
        "utm_term",
        "utm_content",
        "page",
    ]
    .map(|name| match name {
        "page" => format!("page=/{value}"),
        _ => format!("{name}={value}"),
    })
    .join("&");
    let referer = format!("https://{}.example/", "a".repeat(5000));

    visit(&app, &format!("/test?{query}&document_referer={referer}"), &[])
        .await
        .assert_ok();

    let payload = only_visitor(&queue);
    for field in [
        "track_source",
        "track_medium",
        "track_campaign",
        "track_term",
        "track_content",
        "page_entry",
        "track_referer",
    ] {
        let length = payload[field].as_str().map_or(0, str::len);
        assert!((1..=255).contains(&length), "{field}: {length}");
    }
}

#[laravel::test(app = cache_app)]
async fn ignores_a_pagination_page_parameter(app: Application) {
    for (index, query) in ["page=2", "page%5Bnumber%5D=2&page%5Bsize%5D=10"]
        .into_iter()
        .enumerate()
    {
        let queue = queue::fake().only::<SendApiRequest>();

        app.get(format!("/blog?{query}"))
            .with_ip([9, 9, 8, u8::try_from(index).unwrap()])
            .header("user-agent", CHROME)
            .header("sec-fetch-mode", "navigate")
            .await;

        assert_eq!(only_visitor(&queue)["page_entry"], "/blog", "{query}");
    }
}

#[laravel::test(app = cache_app)]
async fn tracks_a_visitor_once_per_day(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    visit(&app, "/test", &[]).await.assert_ok();
    visit(&app, "/blog", &[]).await.assert_ok();
    assert_eq!(visitors(&queue).len(), 1);

    app.travel(1.day());

    visit(&app, "/blog", &[]).await.assert_ok();
    assert_eq!(visitors(&queue).len(), 2);
}

#[laravel::test(app = session_app)]
async fn keeps_the_visitor_in_the_session_by_default(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    let first = visit(&app, "/test", &[]).await;
    first.assert_ok();

    // Another IP in the same session is still the same visitor.
    app.get("/blog")
        .with_ip([1, 1, 1, 1])
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate")
        .with_cookies_from(&first)
        .await
        .assert_ok();

    assert_eq!(visitors(&queue).len(), 1);
}

#[laravel::test(app = cache_app)]
async fn skips_error_responses_and_tracks_the_next_successful_request_with_cache_storage(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    visit(&app, "/missing", &[]).await.assert_not_found();
    assert!(visitors(&queue).is_empty());

    visit(&app, "/pricing", &[]).await.assert_ok();
    assert_eq!(only_visitor(&queue)["page_entry"], "/pricing");
}

#[laravel::test(app = session_app)]
async fn skips_error_responses_and_tracks_the_next_successful_request_with_session_storage(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    let first = visit(&app, "/missing", &[]).await;
    first.assert_not_found();
    assert!(visitors(&queue).is_empty());

    app.get("/pricing")
        .with_ip(PUBLIC_IP)
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate")
        .with_cookies_from(&first)
        .await
        .assert_ok();
    assert_eq!(only_visitor(&queue)["page_entry"], "/pricing");
}

#[laravel::test(app = cache_app)]
async fn does_not_track_bots_headless_browsers_or_missing_user_agents(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    for user_agent in [
        "Googlebot/2.1 (+http://www.google.com/bot.html)",
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/125.0.0.0 Safari/537.36",
        "curl/8.4.0",
    ] {
        app.get("/test")
            .with_ip(PUBLIC_IP)
            .header("user-agent", user_agent)
            .header("sec-fetch-mode", "navigate")
            .await
            .assert_ok();
    }

    app.get("/test").with_ip(PUBLIC_IP).await.assert_ok();

    queue.assert_nothing_pushed();
}

#[laravel::test(app = cache_app)]
async fn does_not_track_modern_chromium_without_sec_fetch_headers(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    app.get("/test")
        .with_ip(PUBLIC_IP)
        .header("user-agent", CHROME)
        .await
        .assert_ok();

    queue.assert_nothing_pushed();
}

#[laravel::test(app = cache_app)]
async fn tracks_browsers_without_sec_fetch_support(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    app.get("/test")
        .with_ip(PUBLIC_IP)
        .header("user-agent", SAFARI)
        .await
        .assert_ok();
    app.get("/test")
        .with_ip([1, 1, 1, 1])
        .header(
            "user-agent",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_14_6) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/79.0.3945.130 Safari/537.36",
        )
        .await
        .assert_ok();

    assert_eq!(visitors(&queue).len(), 2);
}

#[laravel::test(app = cache_app)]
async fn does_not_track_prefetches(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    for (name, value) in [
        ("sec-purpose", "prefetch"),
        ("sec-purpose", "prefetch;prerender"),
        ("purpose", "prefetch"),
        ("x-moz", "prefetch"),
    ] {
        visit(&app, "/test", &[(name, value)]).await.assert_ok();
    }

    queue.assert_nothing_pushed();
}

#[laravel::test(app = cache_app)]
async fn does_not_track_except_paths_or_non_get_requests(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    visit(&app, "/admin/users", &[]).await.assert_ok();
    visit(&app, "/test", &[("x-page", "/admin/settings")]).await.assert_ok();

    queue.assert_nothing_pushed();
}

fn blocked_app() -> Application {
    common::configure()
        .with_envs([
            ("SIMPLESTATS_TRACKING_STORAGE", "cache"),
            ("SIMPLESTATS_BLOCKED_IPS", "8.8.8.8,203.0.113.0/24"),
        ])
        .with_routing(routes)
        .create()
}

#[laravel::test(app = blocked_app)]
async fn does_not_track_blocked_ips_also_behind_a_proxy(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    visit(&app, "/test", &[]).await.assert_ok();

    app.get("/test")
        .with_ip([10, 0, 0, 1])
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate")
        .header("x-real-ip", "203.0.113.50")
        .await
        .assert_ok();

    queue.assert_nothing_pushed();
}

#[laravel::test(app = cache_app)]
async fn resolves_the_ip_from_proxy_headers(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    app.get("/test")
        .with_ip([172, 17, 0, 1])
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate")
        .header("x-real-ip", "203.0.113.9")
        .header("true-client-ip", "192.168.1.1, 203.0.113.3")
        .await
        .assert_ok();

    assert_eq!(only_visitor(&queue)["ip"], "203.0.113.3");
}

#[laravel::test(app = cache_app)]
async fn exposes_the_visitor_and_its_attribution_inside_the_request(app: Application) {
    let _queue = queue::fake().only::<SendApiRequest>();

    let first = visit(&app, "/visit?utm_source=newsletter", &[]).await.json();
    let hash = first["hash"].as_str().unwrap().to_owned();

    assert_eq!(first["source"], "newsletter");
    assert!(visit::is_tracked(&hash).await);
    assert!(!visit::is_tracked("unknown").await);
    assert_eq!(visit::current_visitor_hash(), None);

    // Later requests of the visitor see the stored attribution, not their own query.
    let second = visit(&app, "/visit?utm_source=other", &[]).await.json();
    assert_eq!(second["hash"], hash.as_str());
    assert_eq!(second["source"], "newsletter");
}

#[laravel::test(app = cache_app)]
async fn stores_properties_for_tracked_visitors_only(app: Application) {
    let _queue = queue::fake().only::<SendApiRequest>();

    let hash = visit(&app, "/visit", &[]).await.json()["hash"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut properties = serde_json::Map::new();
    properties.insert("plan".into(), json!("pro"));

    visit::store_properties(&hash, properties.clone()).await;
    visit::store_properties("unknown", properties).await;

    let data = visit::tracking_data(&hash).await.unwrap();
    assert_eq!(data.properties.unwrap()["plan"], "pro");
    assert!(visit::tracking_data("unknown").await.is_none());
}

#[laravel::test(app = cache_app)]
async fn skips_visitors_with_a_referer_the_api_flagged(app: Application) {
    let _http = client::fake().with(
        "simplestats.test/*",
        json!({ "skip": [{ "type": "referer", "value": "spam.test", "ttl": 3600 }] }),
    );

    app.job(SendApiRequest {
        endpoint: Endpoint::Visitor,
        payload: json!({ "visitor_hash": "abc" }),
    })
    .await
    .assert_succeeded();

    let queue = queue::fake().only::<SendApiRequest>();

    visit(&app, "/test", &[("referer", "https://www.Shop.Spam.test/page")])
        .await
        .assert_ok();

    // The skipped visitor stays untracked on its next requests without the referer.
    visit(&app, "/test", &[]).await.assert_ok();

    queue.assert_nothing_pushed();

    app.get("/test")
        .with_ip([1, 2, 3, 4])
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate")
        .header("referer", "https://notspam.test")
        .await
        .assert_ok();

    assert_eq!(only_visitor(&queue)["track_referer"], "notspam.test");
}

#[laravel::test(app = cache_app)]
async fn ignores_skip_hints_of_other_endpoints_and_unknown_types(app: Application) {
    let _http = client::fake().with(
        "simplestats.test/*",
        json!({ "skip": [{ "type": "referer", "value": "spam.test", "ttl": 3600 }, { "type": "ip", "value": "8.8.8.8", "ttl": 60 }] }),
    );

    app.job(SendApiRequest {
        endpoint: Endpoint::User,
        payload: json!({ "id": 1 }),
    })
    .await
    .assert_succeeded();

    let queue = queue::fake().only::<SendApiRequest>();

    visit(&app, "/test", &[("referer", "https://spam.test")])
        .await
        .assert_ok();

    assert_eq!(only_visitor(&queue)["track_referer"], "spam.test");
}

#[laravel::test(app = cache_app)]
async fn dispatches_visitor_tracked_with_the_payload(app: Application) {
    let _queue = queue::fake().only::<SendApiRequest>();
    let events = laravel::event::fake();

    visit(&app, "/test?utm_source=newsletter", &[]).await.assert_ok();

    events.assert_dispatched_where::<simplestats::events::VisitorTracked>(|event| {
        event.payload["track_source"] == "newsletter" && event.payload["page_entry"] == "/test"
    });
}

#[laravel::test(app = api_session_app)]
async fn skips_requests_without_a_session_in_session_storage(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    visit(&app, "/api/ping", &[]).await.assert_ok();
    visit(&app, "/api/ping", &[]).await.assert_ok();

    assert!(visitors(&queue).is_empty());
}
