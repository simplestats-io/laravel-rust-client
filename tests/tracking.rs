use laravel::config::Config as AppConfig;
use laravel::event;
use laravel::event::Event;
use laravel::http::Response;
use laravel::model::{Changes, create, model, update};
use laravel::queue::{self, QueueFake};
use laravel::routing::Routing;
use laravel::session::Session;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};
use simplestats::api::Endpoint;
use simplestats::events::{CustomEventTracked, LoginTracked, UserTracked, VisitorTracked};
use simplestats::jobs::SendApiRequest;
use simplestats::tracking::logins::track_session_login;
use simplestats::tracking::properties::resolve_visitor_properties;
use simplestats::tracking::{format_time, users::track_user};
use simplestats::{
    Person, ResolvesVisitorCustomProperties, SimplestatsServiceProvider, SubscriptionInterval, TrackablePayment,
    TrackablePerson, TrackingSubscription, Visitor, track_custom_event, track_custom_properties, track_login,
};

#[model]
pub struct User {
    pub id: i64,
    pub email: String,
    pub verified: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl TrackablePerson for User {
    fn passes_tracking_condition(&self) -> bool {
        self.verified
    }

    fn tracking_condition_changed(&self, changes: &Changes<Self>) -> bool {
        changes.has(User::verified)
    }

    async fn tracking_properties(&self) -> laravel::Result<Map<String, Value>> {
        assert!(
            !self.email.starts_with("panics"),
            "the application's trait method panicked"
        );

        if self.email.starts_with("broken") {
            return Err(laravel::Error::msg("resolver failed"));
        }

        Ok(Map::from_iter([(
            "domain".to_owned(),
            Value::from(self.email.split('@').nth(1)),
        )]))
    }
}

#[model]
pub struct Payment {
    pub id: i64,
    pub user_id: Option<i64>,
    pub visitor_hash: Option<String>,
    pub gross: i64,
    pub net: i64,
    pub currency: String,
    pub status: String,
    pub plan: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl TrackablePayment for Payment {
    async fn tracking_person(&self) -> laravel::Result<Person> {
        match (self.user_id, &self.visitor_hash) {
            (Some(id), _) => Ok(Person::from(&User::find_or_fail(id).await?)),
            (None, Some(hash)) => Ok(Visitor::new(hash).into()),
            (None, None) => Err(laravel::Error::msg("payment without a person")),
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn tracking_gross(&self) -> f64 {
        self.gross as f64
    }

    #[allow(clippy::cast_precision_loss)]
    fn tracking_net(&self) -> f64 {
        self.net as f64
    }

    fn tracking_currency(&self) -> String {
        self.currency.clone()
    }

    fn tracking_subscription(&self) -> Option<TrackingSubscription> {
        self.plan.as_ref().map(|plan| TrackingSubscription {
            plan: Some(plan.clone()),
            interval: Some(SubscriptionInterval::Month),
        })
    }

    fn passes_tracking_condition(&self) -> bool {
        self.status == "paid"
    }

    fn tracking_condition_changed(&self, changes: &Changes<Self>) -> bool {
        changes.has(Payment::status)
    }
}

struct AbTest;

impl ResolvesVisitorCustomProperties for AbTest {
    async fn resolve(&self, headers: &laravel::http::HeaderMap) -> laravel::Result<Map<String, Value>> {
        let variant = if headers.contains_key("x-beta") { "B" } else { "A" };

        Ok(Map::from_iter([("ab_test".to_owned(), Value::from(variant))]))
    }
}

laravel::db::migrations!(fn migrations = "tests/fixtures/migrations");

fn configure() -> laravel::foundation::ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("SIMPLESTATS_API_URL", "https://simplestats.test/api/v1/"),
            ("SIMPLESTATS_API_TOKEN", "test-token"),
            ("DATABASE_URL", "sqlite::memory:"),
        ])
        .with_migrations(migrations())
        .refresh_database()
        .with_providers(|providers| {
            providers.add(
                SimplestatsServiceProvider::new()
                    .track_users::<User>()
                    .track_payments::<Payment>()
                    .resolve_visitor_properties(AbTest),
            );
        })
}

fn create_app() -> Application {
    configure().create()
}

const CHROME: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/129.0.0.0 Safari/537.36";

fn routes(routing: &mut Routing, _: &AppConfig) {
    routing.web(|route| {
        route.get("/register", register);
        route.get("/register-failing", register_failing);
        route.get("/failing", failing);
        route.get("/login", login);
        route.get("/verify", verify);
        route.get("/order-rolled-back", order_rolled_back);
        route.get("/order-committed", order_committed);
    });
}

/// What the session guard's login leaves in the session (`_auth.web.id`), without a password.
pub async fn login(session: Session) -> &'static str {
    let user = user("taylor@laravel.com", true).await;
    session.put("_auth", json!({ "web": { "id": user.id } }));

    "ok"
}

async fn verify_first_user() {
    let mut user = User::find_or_fail(1).await.unwrap();
    update!(user { verified: true }).await.unwrap();
}

pub async fn verify() -> &'static str {
    verify_first_user().await;

    "ok"
}

async fn ship_order(rolled_back: bool) {
    let user = User::find_or_fail(1).await.unwrap();

    let _ = laravel::db::transaction(async |_| {
        track_custom_event("order-1", "order_shipped", &user).await;

        if rolled_back {
            return Err(laravel::Error::msg("rolled back"));
        }

        Ok(())
    })
    .await;
}

pub async fn order_rolled_back() -> &'static str {
    ship_order(true).await;

    "ok"
}

pub async fn order_committed() -> &'static str {
    ship_order(false).await;

    "ok"
}

pub async fn register() -> &'static str {
    user("taylor@laravel.com", true).await;

    "ok"
}

pub async fn register_failing() -> Response {
    user("taylor@laravel.com", true).await;

    Response::new("error").with_status(500)
}

pub async fn failing() -> Response {
    Response::new("error").with_status(500)
}

fn create_app_with_routes() -> Application {
    configure().with_routing(routes).create()
}

fn create_app_with_tracking_in_the_api_group() -> Application {
    configure()
        .with_envs([("SIMPLESTATS_MIDDLEWARE_GROUPS", "api")])
        .with_routing(routes)
        .create()
}

async fn failing_listener(_event: Event<CustomEventTracked>) -> laravel::Result<()> {
    Err(laravel::Error::msg("the application's listener failed"))
}

fn create_app_with_a_failing_listener() -> Application {
    configure()
        .with_events(|events, _| {
            events.listen(failing_listener);
        })
        .create()
}

async fn visit(app: &Application, uri: &str) {
    app.get(uri)
        .with_ip([8, 8, 8, 8])
        .header("user-agent", CHROME)
        .header("sec-fetch-mode", "navigate")
        .await;
}

fn sent_endpoints(queue: &QueueFake) -> Vec<Endpoint> {
    queue
        .pushed::<SendApiRequest>()
        .into_iter()
        .map(|job| job.endpoint)
        .collect()
}

fn create_disabled_app() -> Application {
    configure().with_envs([("SIMPLESTATS_ENABLED", "false")]).create()
}

fn sent(queue: &QueueFake, endpoint: Endpoint) -> Vec<Value> {
    queue
        .pushed::<SendApiRequest>()
        .into_iter()
        .filter(|job| job.endpoint == endpoint)
        .map(|job| job.payload.clone())
        .collect()
}

async fn user(email: &str, verified: bool) -> User {
    create!(User { email, verified }).await.unwrap()
}

#[laravel::test(app = create_app)]
async fn tracks_a_created_user_as_a_registration(app: Application) {
    let queue = queue::fake();

    let user = app.scope(async || user("taylor@laravel.com", true).await).await;

    let payloads = sent(&queue, Endpoint::User);
    assert_eq!(payloads.len(), 1);
    assert_eq!(
        payloads[0],
        json!({
            "id": user.id,
            "ip": null,
            "user_agent": null,
            "track_referer": null,
            "track_source": null,
            "track_medium": null,
            "track_campaign": null,
            "track_term": null,
            "track_content": null,
            "page_entry": null,
            "add_login": false,
            "visitor_hash": null,
            "time": format_time(user.created_at),
            "properties": { "domain": "laravel.com" },
        })
    );
}

#[laravel::test(app = create_app)]
async fn formats_times_in_utc_with_the_offset(app: Application) {
    let time: Timestamp = "2026-12-01T19:30:00Z".parse().unwrap();

    assert_eq!(
        app.scope(async || format_time(time)).await,
        "2026-12-01 19:30:00 +00:00"
    );
}

#[laravel::test(app = create_app)]
async fn tracks_a_user_without_its_properties_when_they_fail(app: Application) {
    let queue = queue::fake();

    app.scope(async || user("broken@laravel.com", true).await).await;

    assert_eq!(sent(&queue, Endpoint::User)[0]["properties"], json!({}));
}

#[laravel::test(app = create_app)]
async fn waits_for_the_tracking_condition(app: Application) {
    let queue = queue::fake();

    let user = app.scope(async || user("taylor@laravel.com", false).await).await;
    assert!(sent(&queue, Endpoint::User).is_empty());

    let mut user = user;
    app.scope(async || {
        update!(user {
            email: "taylor@example.com"
        })
        .await
        .unwrap()
    })
    .await;
    assert!(sent(&queue, Endpoint::User).is_empty());

    app.scope(async || update!(user { verified: true }).await.unwrap())
        .await;
    let payloads = sent(&queue, Endpoint::User);
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["add_login"], json!(false));

    app.scope(async || {
        update!(user {
            email: "otwell@example.com"
        })
        .await
        .unwrap()
    })
    .await;
    assert_eq!(sent(&queue, Endpoint::User).len(), 1);
}

#[laravel::test(app = create_app_with_routes)]
async fn counts_the_skipped_login_when_the_condition_passes_in_the_users_session(app: Application) {
    let queue = queue::fake();

    let user = app.scope(async || user("taylor@laravel.com", false).await).await;

    app.get("/verify")
        .with_session(json!({ "_auth": { "web": { "id": user.id } } }))
        .await
        .assert_ok();

    assert_eq!(sent(&queue, Endpoint::User)[0]["add_login"], json!(true));
}

#[laravel::test(app = create_app)]
async fn counts_no_login_when_the_condition_passes_in_a_queued_job(app: Application) {
    let queue = queue::fake();

    let user = app.scope(async || user("taylor@laravel.com", false).await).await;

    // A worker restores the hidden context of the request that queued the job; what the client
    // used to store there made the job look like a request of the logged-in user.
    app.scope(async || {
        laravel::context::add_hidden("simplestats.session_user", user.id);
        verify_first_user().await;
    })
    .await;

    assert_eq!(sent(&queue, Endpoint::User)[0]["add_login"], json!(false));
}

#[laravel::test(app = create_app)]
async fn dispatches_the_tracked_event_with_the_payload(app: Application) {
    let _queue = queue::fake();
    let events = event::fake().only::<UserTracked>();

    let user = app.scope(async || user("taylor@laravel.com", true).await).await;

    events.assert_dispatched_where::<UserTracked>(|event| event.payload["id"] == json!(user.id));
}

#[laravel::test(app = create_app)]
async fn tracks_logins(app: Application) {
    let queue = queue::fake();
    let events = event::fake().only::<LoginTracked>();

    let user = app.scope(async || user("taylor@laravel.com", true).await).await;
    app.scope(async || track_login(&user).await).await;

    let payloads = sent(&queue, Endpoint::Login);
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["stats_user_id"], json!(user.id));
    assert_eq!(payloads[0]["stats_user_time"], json!(format_time(user.created_at)));
    assert_eq!(payloads[0]["ip"], Value::Null);
    assert!(payloads[0]["time"].as_str().unwrap().ends_with(" +00:00"));
    events.assert_dispatched_times::<LoginTracked>(1);
}

/// A user whose overridden `tracking_key` has no value.
#[model(table = "users")]
pub struct KeylessUser {
    pub id: i64,
    pub email: String,
    pub verified: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl TrackablePerson for KeylessUser {
    fn tracking_key(&self) -> Value {
        Value::Null
    }
}

#[laravel::test(app = create_app)]
async fn skips_logins_without_a_usable_key(app: Application) {
    let queue = queue::fake();

    app.scope(async || {
        let user = create!(KeylessUser {
            email: "taylor@laravel.com",
            verified: true
        })
        .await
        .unwrap();
        track_login(&user).await;
    })
    .await;

    assert!(sent(&queue, Endpoint::Login).is_empty());
}

#[laravel::test(app = create_app)]
async fn tracks_session_logins_of_the_registered_user_type(app: Application) {
    let queue = queue::fake();

    let verified = app.scope(async || user("taylor@laravel.com", true).await).await;
    let unverified = app.scope(async || user("otwell@laravel.com", false).await).await;

    app.scope(async || {
        track_session_login(&verified.id.to_string()).await;
        track_session_login(&unverified.id.to_string()).await;
        track_session_login("999999").await;
        track_session_login("not a key").await;
    })
    .await;

    let payloads = sent(&queue, Endpoint::Login);
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["stats_user_id"], json!(verified.id));
}

#[laravel::test(app = create_app)]
async fn tracks_payments_of_users(app: Application) {
    let queue = queue::fake();

    let (user, payment) = app
        .scope(async || {
            let user = user("taylor@laravel.com", true).await;
            let payment = create!(Payment {
                user_id: user.id,
                gross: 1999,
                net: 1680,
                currency: "EUR",
                status: "paid",
                plan: "pro",
            })
            .await
            .unwrap();
            (user, payment)
        })
        .await;

    assert_eq!(
        sent(&queue, Endpoint::Payment),
        vec![json!({
            "id": payment.id,
            "gross": 1999,
            "net": 1680,
            "currency": "EUR",
            "subscription_interval": "month",
            "subscription_plan": "pro",
            "time": format_time(payment.created_at),
            "stats_user_id": user.id,
            "stats_user_time": format_time(user.created_at),
        })]
    );
}

#[laravel::test(app = create_app)]
async fn never_drops_payments(app: Application) {
    let queue = queue::fake();

    app.scope(async || {
        create!(Payment {
            visitor_hash: "never-tracked",
            gross: 500,
            net: 500,
            currency: "EUR",
            status: "paid",
        })
        .await
        .unwrap();
        create!(Payment {
            gross: 700,
            net: 700,
            currency: "EUR",
            status: "paid"
        })
        .await
        .unwrap();
    })
    .await;

    let payloads = sent(&queue, Endpoint::Payment);
    assert_eq!(payloads.len(), 2);
    assert_eq!(payloads[0]["visitor_hash"], json!("never-tracked"));
    assert_eq!(payloads[0]["subscription_interval"], Value::Null);
    assert!(payloads[1].get("visitor_hash").is_none() && payloads[1].get("stats_user_id").is_none());
}

#[laravel::test(app = create_app)]
async fn tracks_a_payment_once_its_condition_passes(app: Application) {
    let queue = queue::fake();

    app.scope(async || {
        let mut payment = create!(Payment {
            gross: 500,
            net: 500,
            currency: "EUR",
            status: "pending"
        })
        .await
        .unwrap();
        update!(payment { gross: 600 }).await.unwrap();
        update!(payment { status: "paid" }).await.unwrap();
    })
    .await;

    let payloads = sent(&queue, Endpoint::Payment);
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["gross"], json!(600));
}

#[laravel::test(app = create_app)]
async fn tracks_custom_events_and_properties_of_users(app: Application) {
    let queue = queue::fake();

    let user = app.scope(async || user("taylor@laravel.com", true).await).await;
    app.scope(async || {
        track_custom_event("order-1", "order_shipped", &user).await;
        track_custom_properties([("plan", "pro")], &user).await;
    })
    .await;

    let event = &sent(&queue, Endpoint::CustomEvent)[0];
    assert_eq!(event["id"], json!("order-1"));
    assert_eq!(event["name"], json!("order_shipped"));
    assert_eq!(event["stats_user_id"], json!(user.id));
    assert_eq!(event["stats_user_time"], json!(format_time(user.created_at)));
    assert!(event.get("visitor_hash").is_none());

    let properties = &sent(&queue, Endpoint::CustomProperties)[0];
    assert_eq!(properties["properties"], json!({ "plan": "pro" }));
    assert_eq!(properties["stats_user_id"], json!(user.id));
}

#[laravel::test(app = create_app)]
async fn skips_custom_events_and_properties_of_never_tracked_visitors(app: Application) {
    let queue = queue::fake();

    app.scope(async || {
        track_custom_event("1", "clicked", Visitor::new("unknown")).await;
        track_custom_properties([("plan", "pro")], Visitor::new("unknown")).await;
    })
    .await;

    queue.assert_nothing_pushed();
}

#[laravel::test(app = create_app)]
async fn resolves_visitor_properties_with_the_registered_resolver(app: Application) {
    let mut headers = laravel::http::HeaderMap::new();
    headers.insert("x-beta", "1".parse().unwrap());

    let properties = app.scope(async || resolve_visitor_properties(&headers).await).await;

    assert_eq!(Value::Object(properties), json!({ "ab_test": "B" }));
}

#[laravel::test(app = create_disabled_app)]
async fn tracks_nothing_while_disabled(app: Application) {
    let queue = queue::fake();
    let events = event::fake();

    let user = app.scope(async || user("taylor@laravel.com", true).await).await;
    app.scope(async || {
        track_login(&user).await;
        track_user(&user, false).await;
    })
    .await;

    queue.assert_nothing_pushed();
    events.assert_not_dispatched::<UserTracked>();
}

#[laravel::test(app = create_app_with_routes)]
async fn queues_the_visitor_before_a_registration_of_the_same_request(app: Application) {
    let queue = queue::fake();
    let events = event::fake().only::<VisitorTracked>();

    visit(&app, "/register").await;

    assert_eq!(sent_endpoints(&queue), [Endpoint::Visitor, Endpoint::User]);
    assert_eq!(
        sent(&queue, Endpoint::User)[0]["visitor_hash"],
        sent(&queue, Endpoint::Visitor)[0]["visitor_hash"]
    );
    events.assert_dispatched_times::<VisitorTracked>(1);
}

#[laravel::test(app = create_app_with_routes)]
async fn sends_no_visitor_for_an_error_response(app: Application) {
    let queue = queue::fake();

    visit(&app, "/failing").await;

    assert!(sent_endpoints(&queue).is_empty());
}

#[laravel::test(app = create_app_with_routes)]
async fn keeps_the_visitor_of_an_error_response_that_tracked_a_registration(app: Application) {
    let queue = queue::fake();

    visit(&app, "/register-failing").await;

    assert_eq!(sent_endpoints(&queue), [Endpoint::Visitor, Endpoint::User]);
}

#[laravel::test(app = create_app_with_a_failing_listener)]
async fn never_fails_the_applications_transaction(app: Application) {
    let queue = queue::fake();

    let user = app.scope(async || user("taylor@laravel.com", true).await).await;
    let result = app
        .scope(async || {
            laravel::db::transaction(async |_| {
                track_custom_event("order-1", "order_shipped", &user).await;
                Ok(())
            })
            .await
        })
        .await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(sent(&queue, Endpoint::CustomEvent).len(), 1);
}

#[laravel::test(app = create_app)]
async fn sends_nothing_for_a_rolled_back_transaction(app: Application) {
    let queue = queue::fake();

    let user = app.scope(async || user("taylor@laravel.com", true).await).await;
    let result: laravel::Result<()> = app
        .scope(async || {
            laravel::db::transaction(async |_| {
                track_custom_event("order-1", "order_shipped", &user).await;
                Err(laravel::Error::msg("rolled back"))
            })
            .await
        })
        .await;

    assert!(result.is_err());
    assert!(sent(&queue, Endpoint::CustomEvent).is_empty());
}

/// The visitor of an event tracked inside a transaction is queued by a task of its own.
async fn wait_for_visitor(queue: &QueueFake) {
    for _ in 0..1000 {
        if sent_endpoints(queue).contains(&Endpoint::Visitor) {
            return;
        }

        tokio::task::yield_now().await;
    }
}

#[laravel::test(app = create_app_with_routes)]
async fn keeps_the_visitor_of_an_event_whose_transaction_rolled_back(app: Application) {
    app.scope(async || user("taylor@laravel.com", true).await).await;
    let queue = queue::fake();

    visit(&app, "/order-rolled-back").await;
    wait_for_visitor(&queue).await;

    assert_eq!(sent_endpoints(&queue), [Endpoint::Visitor]);
}

#[laravel::test(app = create_app_with_routes)]
async fn queues_the_visitor_before_an_event_of_a_committed_transaction(app: Application) {
    app.scope(async || user("taylor@laravel.com", true).await).await;
    let queue = queue::fake();

    visit(&app, "/order-committed").await;

    assert_eq!(sent_endpoints(&queue), [Endpoint::Visitor, Endpoint::CustomEvent]);
}

#[laravel::test(app = create_app)]
async fn never_unwinds_a_panic_of_the_application_into_its_create(app: Application) {
    let queue = queue::fake();

    let created = app
        .scope(async || {
            create!(User {
                email: "panics@laravel.com",
                verified: true
            })
            .await
        })
        .await;

    assert!(created.is_ok(), "{created:?}");
    assert!(sent(&queue, Endpoint::User).is_empty());
}

#[laravel::test(app = create_app)]
async fn sends_no_empty_custom_properties(app: Application) {
    let queue = queue::fake();

    let user = app.scope(async || user("taylor@laravel.com", true).await).await;
    app.scope(async || {
        track_custom_properties(Vec::<(String, Value)>::new(), &user).await;
        track_custom_properties([("nested", json!({ "plan": "pro" }))], &user).await;
    })
    .await;

    assert!(sent(&queue, Endpoint::CustomProperties).is_empty());
}

#[laravel::test(app = create_app)]
async fn caps_custom_properties_to_what_the_api_accepts(app: Application) {
    let queue = queue::fake();

    let user = app.scope(async || user("taylor@laravel.com", true).await).await;
    app.scope(async || {
        track_custom_properties(
            (0..80).map(|index| (format!("p{index:02}"), json!("x".repeat(500)))),
            &user,
        )
        .await;
    })
    .await;

    let properties = sent(&queue, Endpoint::CustomProperties)[0]["properties"].clone();
    let properties = properties.as_object().unwrap();
    assert_eq!(properties.len(), 50);
    assert!(properties.values().all(|value| value.as_str().unwrap().len() == 252));
}

#[laravel::test(app = create_app_with_routes)]
async fn tracks_a_session_login_once_after_its_visitor(app: Application) {
    let queue = queue::fake();

    visit(&app, "/login").await;

    assert_eq!(
        sent_endpoints(&queue),
        [Endpoint::Visitor, Endpoint::User, Endpoint::Login]
    );
}

#[laravel::test(app = create_app_with_tracking_in_the_api_group)]
async fn tracks_session_logins_without_the_tracking_middleware_in_the_web_group(app: Application) {
    let queue = queue::fake();

    visit(&app, "/login").await;

    assert_eq!(sent_endpoints(&queue), [Endpoint::User, Endpoint::Login]);
}
