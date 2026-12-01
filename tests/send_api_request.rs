mod common;

use laravel::http::Method;
use laravel::http::client;
use laravel::queue;
use laravel::testing::prelude::*;
use serde_json::json;
use simplestats::api::{self, Endpoint};
use simplestats::jobs::SendApiRequest;

fn job() -> SendApiRequest {
    SendApiRequest {
        endpoint: Endpoint::Visitor,
        payload: json!({ "visitor_hash": "abc" }),
    }
}

#[laravel::test(app = common::create)]
async fn posts_the_payload_with_the_token(app: Application) {
    let http = client::fake().with("simplestats.test/*", json!({}));

    app.job(job()).await.assert_succeeded();

    http.assert_sent(|request| {
        request.method() == Method::POST
            && request.url() == "https://simplestats.test/api/v1/stats-visitor"
            && request.has_header("authorization", "Bearer test-token")
            && request.has_header("accept", "application/json")
            && request.header("x-simplestats-client-version") == Some(api::VERSION)
            && request.data() == json!({ "visitor_hash": "abc" })
    });
}

#[laravel::test(app = common::create)]
async fn drops_requests_the_api_rejects(app: Application) {
    let _http = client::fake().with("simplestats.test/*", 422);

    app.job(job()).await.assert_deleted();
}

#[laravel::test(app = common::create)]
async fn retries_rate_limited_server_errors_and_unreachable_apis_with_backoff(app: Application) {
    let _http = client::fake().with("simplestats.test/*", 429);
    app.job(job()).await.assert_released_after(5.seconds());

    let _http = client::fake().with("simplestats.test/*", 503);
    app.job(job()).attempt(3).await.assert_released_after(60.seconds());

    let _http = client::fake().with("simplestats.test/*", client::failed_connection());
    app.job(job()).attempt(9).await.assert_released_after(24.hours());
}

#[laravel::test(app = common::create)]
async fn gives_up_after_the_last_try(app: Application) {
    let _http = client::fake().with("simplestats.test/*", 500);

    app.job(job()).attempt(15).await.assert_deleted();
}

#[laravel::test(app = common::create)]
async fn dispatches_onto_the_configured_queue(app: Application) {
    let queue = queue::fake();

    app.scope(async || api::dispatch(Endpoint::Login, json!({ "id": 1 })).await)
        .await;

    queue.assert_pushed_where::<SendApiRequest>(|job| job.endpoint == Endpoint::Login && job.queue() == "default");
}

#[laravel::test(app = common::create_without_token)]
async fn dispatches_nothing_without_a_token(app: Application) {
    let queue = queue::fake();

    app.scope(async || api::dispatch(Endpoint::Login, json!({ "id": 1 })).await)
        .await;

    queue.assert_nothing_pushed();
}
