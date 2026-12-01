mod common;

use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::json;

fn create() -> Application {
    common::configure()
        .with_envs([("QUEUE_CONNECTION", "database")])
        .create()
}

fn create_on_sync_queue() -> Application {
    common::configure().with_envs([("QUEUE_CONNECTION", "sync")]).create()
}

fn create_disabled() -> Application {
    common::configure()
        .with_envs([("SIMPLESTATS_ENABLED", "false")])
        .create()
}

#[laravel::test(app = create)]
async fn reports_a_working_setup(app: Application) {
    let http = client::fake().with("simplestats.test/*", 422);

    let output = app.command("simplestats:status").await;

    output
        .assert_successful()
        .assert_output_contains("API token")
        .assert_output_contains("database (driver \"database\", queue \"default\")")
        .assert_output_contains("Page views")
        .assert_output_contains("enabled")
        .assert_output_contains("reachable, token valid")
        .assert_output_contains("Trusted proxies")
        .assert_output_contains("trust_proxies in src/app.rs");

    #[cfg(not(feature = "bot-detection"))]
    output.assert_output_contains("heuristic");
    #[cfg(feature = "bot-detection")]
    output.assert_output_contains("device detector");

    http.assert_sent(|request| {
        request.url() == "https://simplestats.test/api/v1/stats-views"
            && request.data()["views"] == json!([])
            && request.data()["batch_id"].as_str().is_some_and(|id| id.len() == 36)
    });
}

#[laravel::test(app = create)]
async fn fails_when_the_token_is_rejected_or_the_api_is_unreachable(app: Application) {
    let _http = client::fake().with("simplestats.test/*", 401);
    app.command("simplestats:status")
        .await
        .assert_failed()
        .assert_output_contains("token rejected (HTTP 401)");

    let _http = client::fake().with("simplestats.test/*", client::failed_connection());
    app.command("simplestats:status")
        .await
        .assert_failed()
        .assert_output_contains("not reachable at https://simplestats.test/api/v1/");
}

#[laravel::test(app = create)]
async fn skips_the_api_check_on_request(app: Application) {
    let http = client::fake();

    app.command("simplestats:status --skip-api").await.assert_successful();

    http.assert_nothing_sent();
}

#[laravel::test(app = create_on_sync_queue)]
async fn explains_why_page_views_are_off_on_the_sync_queue(app: Application) {
    let _http = client::fake().with("simplestats.test/*", 422);

    app.command("simplestats:status")
        .await
        .assert_successful()
        .assert_output_contains("off, the \"sync\" queue would send every view inside the web request");
}

#[laravel::test(app = common::create_without_token)]
async fn fails_without_a_token(app: Application) {
    let http = client::fake();

    app.command("simplestats:status")
        .await
        .assert_failed()
        .assert_output_contains("missing, set SIMPLESTATS_API_TOKEN");

    http.assert_nothing_sent();
}

#[laravel::test(app = create_disabled)]
async fn works_while_tracking_is_disabled(app: Application) {
    app.command("simplestats:status")
        .await
        .assert_successful()
        .assert_output_contains("disabled (SIMPLESTATS_ENABLED=false)");
}
