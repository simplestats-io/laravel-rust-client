mod common;

use laravel::config::Config as AppConfig;
use laravel::queue::{self, QueueFake};
use laravel::routing::Routing;
use laravel::testing::TestRequest;
use laravel::testing::prelude::*;
use serde_json::Value;
use simplestats::api::Endpoint;
use simplestats::jobs::SendApiRequest;

const CHROME: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/129.0.0.0 Safari/537.36";

fn routes(routing: &mut Routing, _: &AppConfig) {
    routing.web(|route| {
        route.get("/api/me", me);
        route.get("/test", me);
    });
}

pub async fn me() -> &'static str {
    "{\"user\":null}"
}

fn configure(storage: &str) -> laravel::foundation::ApplicationBuilder {
    common::configure()
        .with_envs([
            ("SIMPLESTATS_TRACKING_STORAGE", storage),
            ("SIMPLESTATS_BEACON_ENABLED", "true"),
            ("SIMPLESTATS_BEACON_PATH", "/assets/v/"),
            ("SIMPLESTATS_OWN_DOMAINS", "marketing.test,spa.test"),
            ("APP_URL", "http://localhost"),
        ])
        .with_routing(routes)
}

fn cache_app() -> Application {
    configure("cache").create()
}

fn session_app() -> Application {
    configure("session").create()
}

fn disabled_app() -> Application {
    common::configure()
        .with_env("SIMPLESTATS_TRACKING_STORAGE", "cache")
        .with_routing(routes)
        .create()
}

fn api_group_app() -> Application {
    configure("cache")
        .with_env("SIMPLESTATS_MIDDLEWARE_GROUPS", "api")
        .create()
}

fn beacon(app: &Application, uri: &str) -> TestRequest {
    app.get(uri)
        .with_ip([8, 8, 8, 8])
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "no-cors")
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

#[laravel::test(app = disabled_app)]
async fn does_not_register_the_beacon_when_disabled(app: Application) {
    app.get("/assets/v").await.assert_not_found();
    app.get("/assets/v.js").await.assert_not_found();
}

#[laravel::test(app = cache_app)]
async fn responds_with_an_uncacheable_pixel(app: Application) {
    let response = beacon(&app, "/assets/v").await;

    response
        .assert_ok()
        .assert_header("content-type", "image/gif")
        .assert_header_contains("cache-control", "no-store");
    assert!(response.text().starts_with("GIF89a"));
}

#[laravel::test(app = cache_app)]
async fn serves_a_cacheable_script_that_never_counts_as_a_visit(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    let response = beacon(&app, "/assets/v.js").header("host", "evil.test").await;

    response
        .assert_ok()
        .assert_header_contains("content-type", "application/javascript")
        .assert_header_contains("cache-control", "public");
    assert!(response.text().contains("\"http://localhost/assets/v\""));
    assert!(!response.text().contains("evil.test"));

    queue.assert_nothing_pushed();
}

#[laravel::test(app = cache_app)]
async fn derives_the_entry_page_and_tracking_codes_from_the_referer(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/assets/v")
        .header(
            "referer",
            "http://localhost/pricing?utm_source=newsletter&utm_medium=email&utm_campaign=spring&utm_term=seo&utm_content=hero",
        )
        .await
        .assert_ok();

    let payload = only_visitor(&queue);
    assert_eq!(payload["page_entry"], "/pricing");
    assert_eq!(payload["track_source"], "newsletter");
    assert_eq!(payload["track_medium"], "email");
    assert_eq!(payload["track_campaign"], "spring");
    assert_eq!(payload["track_term"], "seo");
    assert_eq!(payload["track_content"], "hero");
}

#[laravel::test(app = cache_app)]
async fn prefers_explicit_params_over_the_referer(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(
        &app,
        "/assets/v?page=/landing&utm_source=twitter&document_referer=https%3A%2F%2Fnews.test%2Farticle",
    )
    .header("referer", "http://localhost/pricing?utm_source=newsletter")
    .await
    .assert_ok();

    let payload = only_visitor(&queue);
    assert_eq!(payload["page_entry"], "/landing");
    assert_eq!(payload["track_source"], "twitter");
    assert_eq!(payload["track_referer"], "news.test");
}

#[laravel::test(app = cache_app)]
async fn ignores_array_values_injected_through_the_referer(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/assets/v")
        .header("referer", "http://localhost/pricing?utm_source[]=array")
        .await
        .assert_ok();

    assert_eq!(only_visitor(&queue)["track_source"], Value::Null);
}

#[laravel::test(app = cache_app)]
async fn never_records_the_beacon_path_as_entry_page(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/assets/v").await.assert_ok();

    assert_eq!(only_visitor(&queue)["page_entry"], Value::Null);
}

#[laravel::test(app = cache_app)]
async fn tracks_a_beacon_visitor_only_once(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/assets/v")
        .header("referer", "http://localhost/first")
        .await;
    beacon(&app, "/assets/v")
        .header("referer", "http://localhost/second")
        .await;

    assert_eq!(only_visitor(&queue)["page_entry"], "/first");
}

#[laravel::test(app = cache_app)]
async fn drops_bots_hotlinks_and_except_pages(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    app.get("/assets/v")
        .with_ip([8, 8, 8, 8])
        .header("user-agent", "Googlebot/2.1 (+http://www.google.com/bot.html)")
        .header("referer", "http://localhost/blog")
        .await
        .assert_ok();

    beacon(&app, "/assets/v")
        .header("referer", "https://hotlink.test/stolen?utm_source=spam")
        .await
        .assert_ok();
    beacon(&app, "/assets/v")
        .header("referer", "https://docs.marketing.test/")
        .await
        .assert_ok();
    beacon(&app, "/assets/v")
        .header("referer", "https://app.www.marketing.test/")
        .await
        .assert_ok();
    beacon(&app, "/assets/v?page=/pricing")
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_ok();
    beacon(&app, "/assets/v?page=/admin/settings")
        .header("referer", "https://marketing.test/")
        .await
        .assert_ok();
    beacon(&app, "/assets/v")
        .header("referer", "http://localhost/admin/reports")
        .await
        .assert_ok();

    queue.assert_nothing_pushed();
}

#[laravel::test(app = cache_app)]
async fn counts_same_site_beacons_without_a_referer(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/assets/v?page=/pricing")
        .header("sec-fetch-site", "same-site")
        .await
        .assert_ok();

    assert_eq!(only_visitor(&queue)["page_entry"], "/pricing");
}

#[laravel::test(app = cache_app)]
async fn tracks_cross_site_beacons_of_own_domains_with_cache_storage(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(
        &app,
        "/assets/v?page=/pricing&document_referer=https%3A%2F%2Fwww.marketing.test%2Fpricing",
    )
    .header("referer", "https://marketing.test/")
    .header("sec-fetch-site", "cross-site")
    .await
    .assert_ok();

    let payload = only_visitor(&queue);
    assert_eq!(payload["page_entry"], "/pricing");
    assert_eq!(payload["track_referer"], Value::Null);
}

#[laravel::test(app = session_app)]
async fn drops_cookieless_cross_site_beacons_with_session_storage(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/assets/v?page=/pricing")
        .header("referer", "https://marketing.test/")
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_ok();
    queue.assert_nothing_pushed();
}

#[laravel::test(app = cache_app)]
async fn lets_the_beacon_start_the_visit_when_an_api_call_arrives_first(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/api/me")
        .header("sec-fetch-mode", "cors")
        .header("sec-fetch-dest", "empty")
        .await
        .assert_ok();

    beacon(&app, "/assets/v?page=/landing&utm_source=newsletter")
        .header("referer", "https://spa.test/")
        .header("sec-fetch-dest", "empty")
        .await
        .assert_ok();

    let payload = only_visitor(&queue);
    assert_eq!(payload["page_entry"], "/landing");
    assert_eq!(payload["track_source"], "newsletter");
}

#[laravel::test(app = cache_app)]
async fn starts_the_visit_from_a_background_request_that_forwards_the_page(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/api/me?utm_source=newsletter")
        .header("sec-fetch-mode", "cors")
        .header("sec-fetch-dest", "empty")
        .header("x-page", "/landing")
        .await
        .assert_ok();

    assert_eq!(only_visitor(&queue)["page_entry"], "/landing");
}

#[laravel::test(app = disabled_app)]
async fn starts_the_visit_from_a_background_request_when_the_beacon_is_disabled(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/api/me")
        .header("sec-fetch-mode", "cors")
        .header("sec-fetch-dest", "empty")
        .await
        .assert_ok();

    assert_eq!(only_visitor(&queue)["page_entry"], "/api/me");
}

#[laravel::test(app = cache_app)]
async fn starts_the_visit_from_page_loads_when_the_beacon_is_enabled(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/test")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .await
        .assert_ok();

    assert_eq!(only_visitor(&queue)["page_entry"], "/test");
}

#[laravel::test(app = api_group_app)]
async fn registers_the_beacon_without_prefix_when_api_is_the_first_group(app: Application) {
    let queue = queue::fake().only::<SendApiRequest>();

    beacon(&app, "/assets/v")
        .header("referer", "http://localhost/docs")
        .await
        .assert_ok();

    assert_eq!(only_visitor(&queue)["page_entry"], "/docs");
}
