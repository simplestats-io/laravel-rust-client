mod common;

use simplestats::Config;
use simplestats::config::TrackingStorage;

#[laravel::test]
async fn has_the_defaults_of_the_laravel_client() {
    let app = common::without_credentials().create();
    let config = app.config().section::<Config>();

    assert!(config.enabled);
    assert_eq!(config.except, ["telescope*", "horizon*", "pulse*", "admin*"]);
    assert!(config.own_domains.is_empty());
    assert!(config.blocked_ips.is_empty());
    assert_eq!(config.api_url, "https://simplestats.io/api/v1/");
    assert_eq!(config.api_token(), None);
    assert_eq!(config.queue, "default");
    assert!(!config.log_errors);
    assert_eq!(config.middleware_groups, ["web"]);
    assert_eq!(config.tracking_storage, TrackingStorage::Session);
    assert!(!config.beacon.enabled);
    assert_eq!(config.beacon.path, "assets/v");
    assert!(config.page_views.enabled);
    assert_eq!(config.tracking_codes["source"], ["utm_source", "ref"]);
    assert_eq!(config.tracking_codes["medium"], ["utm_medium", "adGroup", "adGroupId"]);
}

#[laravel::test]
async fn reads_the_environment() {
    let app = common::configure()
        .with_envs([
            ("SIMPLESTATS_ENABLED", "false"),
            ("SIMPLESTATS_OWN_DOMAINS", "my-app.com, www.my-app.com"),
            ("SIMPLESTATS_QUEUE", "stats"),
            ("SIMPLESTATS_MIDDLEWARE_GROUPS", "web,api"),
            ("SIMPLESTATS_TRACKING_STORAGE", "cache"),
            ("SIMPLESTATS_BEACON_ENABLED", "true"),
            ("SIMPLESTATS_BEACON_PATH", "x/y"),
            ("SIMPLESTATS_PAGE_VIEWS", "false"),
        ])
        .create();
    let config = app.config().section::<Config>();

    assert!(!config.enabled);
    assert_eq!(config.own_domains, ["my-app.com", "www.my-app.com"]);
    assert_eq!(config.queue, "stats");
    assert_eq!(config.middleware_groups, ["web", "api"]);
    assert_eq!(config.tracking_storage, TrackingStorage::Cache);
    assert!(config.beacon.enabled);
    assert_eq!(config.beacon.path, "x/y");
    assert!(!config.page_views.enabled);
}

#[laravel::test]
async fn never_prints_the_api_token() {
    let app = common::configure()
        .with_envs([("SIMPLESTATS_API_TOKEN", "secret-project-token")])
        .create();
    let printed = format!("{:?}", app.config().section::<Config>());

    assert!(!printed.contains("secret-project-token"), "{printed}");
    assert!(printed.contains("api_token: Some(\"[redacted]\")"), "{printed}");
    assert!(printed.contains("queue: \"default\""), "{printed}");
}

#[cfg(feature = "bot-detection")]
#[laravel::test]
async fn warms_the_bot_detector_in_production_servers_through_a_tick() {
    let app = common::configure().with_envs([("APP_ENV", "production")]).create();

    app.tick("simplestats:warm-bot-detection").await.unwrap();
}

#[laravel::test]
#[should_panic(expected = "no tick is named")]
async fn does_not_warm_the_bot_detector_outside_production() {
    let app = common::create();

    let _ = app.tick("simplestats:warm-bot-detection").await;
}
