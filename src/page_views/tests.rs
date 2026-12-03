use super::buffer::{self, PageViewBuffer, View};
use super::job::SendPageViews;
use super::{FLUSH_TICK, qualifies, qualifies_ping, record};
use crate::SimplestatsServiceProvider;
use laravel::foundation::ApplicationBuilder;
use laravel::http::client;
use laravel::http::{HeaderMap, HeaderValue, Method};
use laravel::queue;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

async fn buffered(app: &Application) -> Vec<View> {
    app.scope(async || laravel::resolve::<PageViewBuffer>().await.unwrap().buffered())
        .await
}

async fn pending_batch_ids(app: &Application) -> Vec<String> {
    app.scope(async || laravel::resolve::<PageViewBuffer>().await.unwrap().pending_batch_ids())
        .await
}

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("SIMPLESTATS_API_URL", "https://simplestats.test/api/v1/"),
            ("SIMPLESTATS_API_TOKEN", "test-token"),
            ("QUEUE_CONNECTION", "database"),
        ])
        .with_providers(|providers| {
            providers.add(SimplestatsServiceProvider::new());
        })
}

fn create() -> Application {
    configure().create()
}

fn create_on_sync_queue() -> Application {
    configure().with_envs([("QUEUE_CONNECTION", "sync")]).create()
}

fn create_without_page_views() -> Application {
    configure().with_envs([("SIMPLESTATS_PAGE_VIEWS", "false")]).create()
}

const HASH: &str = "0123456789abcdef0123456789abcdef";

/// 2026-12-01 10:00:00 UTC, the start of a minute.
const MINUTE: i64 = 1_796_119_200;

fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.insert(*name, HeaderValue::from_static(value));
    }
    map
}

fn document() -> HeaderMap {
    headers(&[("sec-fetch-dest", "document"), ("accept", "text/html")])
}

fn html() -> HeaderMap {
    headers(&[("content-type", "text/html; charset=utf-8")])
}

fn view(t: i64, n: u32, p: &str) -> View {
    View {
        h: HASH.to_owned(),
        t,
        n,
        p: p.to_owned(),
    }
}

async fn record_all(app: &Application, views: &[(&str, i64)]) {
    let views: Vec<(String, i64)> = views.iter().map(|(page, at)| ((*page).to_owned(), *at)).collect();
    app.scope(async || {
        for (page, at) in &views {
            record(HASH, page, *at).await;
        }
    })
    .await;
}

#[laravel::test(app = create)]
async fn counts_document_and_inertia_page_loads(app: Application) {
    app.scope(async || {
        assert!(qualifies(&Method::GET, &document(), "/pricing", 200, &html()));
        assert!(qualifies(&Method::GET, &document(), "/pricing", 304, &HeaderMap::new()));
        assert!(qualifies(
            &Method::GET,
            &headers(&[("x-inertia", "true")]),
            "/dashboard",
            200,
            &headers(&[("x-inertia", "true"), ("content-type", "application/json")]),
        ));
        assert!(qualifies(
            &Method::GET,
            &headers(&[("hx-request", "true"), ("hx-boosted", "true")]),
            "/docs",
            200,
            &html(),
        ));
    })
    .await;
}

#[laravel::test(app = create)]
async fn ignores_requests_that_are_no_page_views(app: Application) {
    app.scope(async || {
        assert!(!qualifies(&Method::POST, &document(), "/pricing", 200, &html()));
        assert!(!qualifies(
            &Method::GET,
            &headers(&[("sec-fetch-dest", "document"), ("sec-purpose", "prefetch")]),
            "/pricing",
            200,
            &html()
        ));
        assert!(!qualifies(
            &Method::GET,
            &headers(&[("sec-fetch-dest", "empty")]),
            "/api/x",
            200,
            &html()
        ));
        assert!(!qualifies(
            &Method::GET,
            &headers(&[("x-inertia", "true"), ("x-inertia-partial-component", "Dashboard")]),
            "/dashboard",
            200,
            &headers(&[("x-inertia", "true")]),
        ));
        assert!(!qualifies(
            &Method::GET,
            &headers(&[("hx-request", "true")]),
            "/docs",
            200,
            &html()
        ));
        assert!(!qualifies(
            &Method::GET,
            &headers(&[("x-livewire", "1")]),
            "/docs",
            200,
            &html()
        ));
        assert!(!qualifies(&Method::GET, &document(), "/pricing", 404, &html()));
        assert!(!qualifies(
            &Method::GET,
            &document(),
            "/pricing",
            200,
            &headers(&[("content-type", "application/json")])
        ));
        assert!(!qualifies(
            &Method::GET,
            &document(),
            "/invoice",
            200,
            &headers(&[
                ("content-type", "text/html"),
                ("content-disposition", "attachment; filename=a.html")
            ]),
        ));
        assert!(!qualifies(&Method::GET, &document(), "/admin/users", 200, &html()));
        assert!(!qualifies(&Method::GET, &document(), "/%61dmin", 200, &html()));
        assert!(!qualifies(&Method::GET, &document(), "/logo.png", 200, &html()));
    })
    .await;
}

#[laravel::test(app = create)]
async fn pings_only_check_their_status(app: Application) {
    app.scope(async || {
        let pixel = headers(&[("sec-fetch-dest", "image")]);

        assert!(qualifies_ping(&Method::GET, &pixel, "/landing", 200));
        assert!(!qualifies_ping(&Method::GET, &pixel, "/landing", 404));
        assert!(!qualifies_ping(&Method::GET, &pixel, "/admin", 200));
        assert!(!qualifies_ping(
            &Method::GET,
            &headers(&[("purpose", "prefetch")]),
            "/landing",
            200
        ));
    })
    .await;
}

#[laravel::test(app = create)]
async fn aggregates_views_per_visitor_minute_and_page(app: Application) {
    record_all(
        &app,
        &[
            ("/a", MINUTE + 1),
            ("/b?ref=x", MINUTE + 20),
            ("/a/", MINUTE + 59),
            ("/b", MINUTE + 60),
            ("/b#top", MINUTE + 61),
        ],
    )
    .await;

    // The repeat of /b at +61 is the visitor's last page and does not count.
    assert_eq!(
        buffered(&app).await,
        vec![view(MINUTE, 2, "/a"), view(MINUTE, 1, "/b"), view(MINUTE + 60, 1, "/b")]
    );
}

#[laravel::test(app = create)]
async fn caps_views_per_visitor_and_day(app: Application) {
    let views: Vec<(String, i64)> = (0..150)
        .map(|index| (format!("/p{}", index % 2), MINUTE + index))
        .collect();
    let views: Vec<(&str, i64)> = views.iter().map(|(page, at)| (page.as_str(), *at)).collect();
    record_all(&app, &views).await;

    let counted: u32 = buffered(&app).await.iter().map(|view| view.n).sum();
    assert_eq!(counted, 100);

    record_all(&app, &[("/p0", MINUTE + 86_400)]).await;
    assert!(buffered(&app).await.contains(&view(MINUTE + 86_400, 1, "/p0")));
}

#[laravel::test(app = create)]
async fn the_buffer_is_bounded(app: Application) {
    app.scope(async || {
        for index in 0..10_050 {
            record(&format!("{index:032x}"), "/", MINUTE).await;
        }
    })
    .await;

    assert_eq!(buffered(&app).await.len(), 10_000);
}

#[laravel::test(app = create)]
async fn a_view_dropped_by_a_full_buffer_does_not_count_toward_the_dedup(app: Application) {
    let _queue = queue::fake();

    app.scope(async || {
        for index in 0..10_000 {
            record(&format!("{index:032x}"), "/", MINUTE).await;
        }
        record(HASH, "/a", MINUTE).await;
    })
    .await;
    app.tick(FLUSH_TICK).await.unwrap();
    record_all(&app, &[("/a", MINUTE + 1)]).await;

    assert_eq!(buffered(&app).await, vec![view(MINUTE, 1, "/a")]);
}

#[laravel::test(app = create)]
async fn the_tick_queues_the_buffer_as_one_batch(app: Application) {
    let queue = queue::fake();

    record_all(&app, &[("/a", MINUTE), ("/b", MINUTE + 1)]).await;
    app.tick(FLUSH_TICK).await.unwrap();

    queue.assert_pushed_times::<SendPageViews>(1);
    queue.assert_pushed_where::<SendPageViews>(|job| {
        let payload = job.payload();

        job.queue() == "default"
            && payload["views"]
                == json!([{ "h": HASH, "t": MINUTE, "n": 1, "p": "/a" }, { "h": HASH, "t": MINUTE, "n": 1, "p": "/b" }])
            && payload["meta"] == json!({ "mode": "worker" })
            && payload["batch_id"].as_str().is_some_and(|id| id.len() == 36)
    });
    assert!(buffered(&app).await.is_empty());
    assert!(pending_batch_ids(&app).await.is_empty());

    app.tick(FLUSH_TICK).await.unwrap();
    queue.assert_pushed_times::<SendPageViews>(1);
}

#[laravel::test(app = create)]
async fn splits_large_buffers_into_batches_of_1000(app: Application) {
    let queue = queue::fake();

    app.scope(async || {
        for index in 0..2500 {
            record(&format!("{index:032x}"), "/", MINUTE).await;
        }
    })
    .await;
    app.tick(FLUSH_TICK).await.unwrap();

    queue.assert_pushed_times::<SendPageViews>(3);
    queue.assert_pushed_where::<SendPageViews>(|job| job.views.len() == 500);
}

fn batch() -> SendPageViews {
    SendPageViews::new(
        "0195c0de-0000-7000-8000-000000000001".to_owned(),
        vec![view(MINUTE, 2, "/a")],
    )
}

#[laravel::test(app = create)]
async fn sends_the_batch_to_the_views_endpoint(app: Application) {
    let http = client::fake().with("simplestats.test/*", json!({ "accepted": 1 }));

    app.job(batch()).await.assert_succeeded();

    http.assert_sent(|request| {
        request.url() == "https://simplestats.test/api/v1/stats-views"
            && request.has_header("authorization", "Bearer test-token")
            && request.data()
                == json!({
                    "batch_id": "0195c0de-0000-7000-8000-000000000001",
                    "views": [{ "h": HASH, "t": MINUTE, "n": 2, "p": "/a" }],
                    "meta": { "mode": "worker" },
                })
    });
}

#[laravel::test(app = create)]
async fn retries_keep_the_batch_id_and_stay_below_a_day(app: Application) {
    let http = client::fake().with("simplestats.test/*", 503);

    app.job(batch()).await.assert_released_after(5.seconds());
    app.job(batch()).attempt(5).await.assert_released_after(1.hours());
    app.job(batch()).attempt(8).await.assert_released_after(12.hours());
    app.job(batch()).attempt(9).await.assert_deleted();

    http.assert_sent_count(4);
    http.assert_sent(|request| request.data()["batch_id"] == "0195c0de-0000-7000-8000-000000000001");
    http.assert_not_sent(|request| request.data()["batch_id"] != "0195c0de-0000-7000-8000-000000000001");

    let _http = client::fake().with("simplestats.test/*", 422);
    app.job(batch()).await.assert_deleted();
}

#[laravel::test(app = create)]
async fn a_pause_answer_stops_counting_and_sending_until_it_expires(app: Application) {
    let _http = client::fake().with("simplestats.test/*", json!({ "pause": 3600 }));
    let queue = queue::fake();

    app.job(batch()).await.assert_succeeded();

    let now = app.scope(async || laravel::now().timestamp().as_second()).await;
    let until: Option<i64> = app
        .scope(async || laravel::cache::get(buffer::PAUSE_CACHE_KEY).await.unwrap())
        .await;
    assert_eq!(until, Some(now + 3600));

    record_all(&app, &[("/a", now)]).await;
    assert!(buffered(&app).await.is_empty());

    let http = client::fake().with("simplestats.test/*", json!({}));
    app.job(batch()).await.assert_succeeded();
    http.assert_nothing_sent();

    app.travel(61.minutes());
    let now = app.scope(async || laravel::now().timestamp().as_second()).await;
    record_all(&app, &[("/a", now)]).await;
    app.tick(FLUSH_TICK).await.unwrap();
    queue.assert_pushed_times::<SendPageViews>(1);
}

#[laravel::test(app = create)]
async fn a_pause_from_another_process_clears_the_buffer(app: Application) {
    let queue = queue::fake();

    record_all(&app, &[("/a", MINUTE)]).await;
    app.scope(async || {
        let until = laravel::now().timestamp().as_second() + 600;
        laravel::cache::put(buffer::PAUSE_CACHE_KEY, until, 10.minutes())
            .await
            .unwrap();
    })
    .await;
    app.tick(FLUSH_TICK).await.unwrap();

    queue.assert_nothing_pushed();
    assert!(buffered(&app).await.is_empty());
}

#[laravel::test(app = create_on_sync_queue)]
async fn page_views_are_off_on_the_sync_queue(app: Application) {
    record_all(&app, &[("/a", MINUTE)]).await;
    assert!(buffered(&app).await.is_empty());
    app.scope(async || assert!(!qualifies(&Method::GET, &document(), "/a", 200, &html())))
        .await;
}

#[laravel::test(app = create_without_page_views)]
async fn page_views_can_be_disabled(app: Application) {
    record_all(&app, &[("/a", MINUTE)]).await;
    assert!(buffered(&app).await.is_empty());
}

#[test]
fn pause_answers_are_read_leniently() {
    let pause = |body: Value| super::job::pause_seconds(&body);

    assert_eq!(pause(json!({ "pause": 60 })), Some(60));
    assert_eq!(pause(json!({ "pause": "60" })), Some(60));
    assert_eq!(pause(json!({ "pause": 0 })), None);
    assert_eq!(pause(json!({ "pause": null })), None);
    assert_eq!(pause(json!({ "accepted": 1 })), None);
}
