# Architecture

Notes for contributors. Everything below was verified against the `laravel-rust` 0.1.2 source and, where marked "verified in test app", by running it in a Laravel Rust application. The PHP client [laravel-client](https://github.com/simplestats-io/laravel-client) is the reference implementation; deviations from it are listed per section.

## Module layout

```
src/
  lib.rs                  public surface: Config, SimplestatsServiceProvider, TrackablePerson, modules
  provider.rs             SimplestatsServiceProvider: config discovery, calls each feature's register fn
  config.rs               Config section (all keys of simplestats-client.php), TrackingStorage, Beacon, PageViews
  api/mod.rs              Endpoint enum, api::request(&Config) (base PendingRequest), api::dispatch(endpoint, payload)
  api/response.rs         api::succeeded(endpoint, &body): extension point for successful responses (skip hints)
  jobs/mod.rs             queued jobs
  jobs/send_api_request.rs  SendApiRequest (tries 15, laravel-client backoff, 4xx drop, log_errors)
  rules/                  ports of php-client src/Rules, with the same fixed test vectors
    visitor_hash.rs host.rs page_path.rs page_view.rs tracking_codes.rs subscription_interval.rs bot.rs
  visit.rs                TrackingData, current_visitor_hash (task-local), tracking storage (session/cache)
  middleware/mod.rs       check_tracking middleware, group registration, page-view hook, after-response send
  middleware/ip.rs        IP resolution, public-IP check, blocked IPs + CIDR, untrusted-proxy warning
  middleware/beacon.rs    beacon context, pixel and script routes (beacon.js embedded)
  middleware/skip_rules.rs  skip hints (remember / should_skip), fed by api/response.rs
  tracking/mod.rs         Registry (container instance), session-user + login middleware, after_response, time/key helpers, send()
  tracking/users.rs       TrackablePerson, Created<U>/Updated<U> listeners, track_user
  tracking/logins.rs      track_login, track_session_login (called after the response of a login request)
  tracking/payments.rs    TrackablePayment, TrackingSubscription, Created<P>/Updated<P> listeners, track_payment
  tracking/custom.rs      track_custom_event, track_custom_properties
  tracking/person.rs      Person (user or visitor attribution), Visitor
  tracking/properties.rs  ResolvesVisitorCustomProperties, resolve_visitor_properties
  tracking/events.rs      VisitorTracked, UserTracked, LoginTracked, PaymentTracked, CustomEventTracked, CustomPropertiesTracked
  page_views/mod.rs       qualifies / qualifies_ping / record (called by the middleware), flush tick
  page_views/qualifier.rs PageViewQualifier port (Inertia, Livewire, Turbo, htmx, except)
  page_views/buffer.rs    in-process buffer, per visitor-day dedup and cap, sealing, pause
  page_views/job.rs       SendPageViews (tries 9, about 22 h), reads `pause`
  page_views/settings.rs  enabled / sync queue / queue connection and driver
  page_views/tests.rs     unit tests (they read the crate-private buffer, so they live in the crate)
  commands.rs             simplestats:status
tests/
  common/mod.rs           configure() / create() / without_credentials() / create_without_token()
  config.rs               defaults and env reading
  send_api_request.rs     job behaviour against client::fake()
```

`SimplestatsServiceProvider::register` calls, in this order: `commands::register` (always, so `simplestats:status` also works while disabled), then returns early when `enabled = false`, then `middleware::register`, `tracking::register`, `page_views::register`, then the typed registrations added through builder methods (`track_users::<U>()`). Builder methods for typed registrations live in `provider.rs`.

Shared building blocks to reuse rather than duplicate: `rules::*`, `api::dispatch`, `api::Endpoint`, `Config`.

## Crate setup

```toml
[lib]
name = "simplestats"            # env!("CARGO_CRATE_NAME") == "simplestats"

[dependencies]
laravel-rust = { version = "0.1", default-features = false, features = ["database"] }

[dev-dependencies]
laravel-rust = { version = "0.1", default-features = false, features = ["database-sqlite"] }

[features]                       # only for building the crate on its own
postgres = ["laravel-rust/database-postgres"]
mysql = ["laravel-rust/database-mysql"]
sqlite = ["laravel-rust/database-sqlite"]
```

- `database` is needed for `laravel::model::Created` / `Updated` (the `model` module is behind it).
- Deviation found: `laravel-rust`'s `database` feature does not compile without a driver feature (`AnyConnection` becomes an empty enum, 57 errors). Applications always enable one, so this is no problem for them. For the crate itself, `cargo test` / `cargo clippy --all-targets` work through the dev-dependency, plain `cargo build` / `cargo clippy` need `--features sqlite` (or postgres/mysql). docs.rs builds with `sqlite`.
- `[profile.dev.package.ua-detector] opt-level = 3` speeds up the bot detector in our own tests. Profile settings of a dependency are ignored by Cargo, so apps must add it themselves; the README should recommend it.

## Wiring into an application (verified in test app)

```toml
# Cargo.toml of the app, e.g. with a local checkout of this crate
simplestats-laravel-rust-client = { path = "packages/simplestats-io/laravel-rust-client" }
```

```rust
// src/app.rs
Application::configure()
    .with_providers(|providers| {
        providers.add(simplestats::SimplestatsServiceProvider::new().track_users::<User>());
    })

// src/models/user.rs
impl simplestats::TrackablePerson for User {}
```


## Verified framework APIs

### Service provider and config

```rust
impl ServiceProvider for SimplestatsServiceProvider {
    fn config(&self, config: &mut laravel::config::Config, env: &laravel::config::Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);   // loads every #[derive(Section)] of this crate
    }
    fn register(&self, app: &mut laravel::container::Registrar) { /* app.config() is final here */ }
    async fn boot(&self, app: &laravel::container::Container) -> laravel::Result<()> { Ok(()) }
}
```

- Reading config: in `register`/`boot` use `app.config().section::<Config>()`. At runtime `laravel::config().section::<Config>()`, but bind the guard first (`let app_config = laravel::config(); let config = app_config.section::<Config>();`), a one-liner is a borrow error (E0716). In handlers, middleware, jobs and listeners take `Section<Config>` as an argument.
- `#[derive(Section)]` field options: `#[env("NAME", default = ..)]`, `separator = ","` for `Vec<String>`, `with = fn(&Env) -> Option<T>` for nested structs (used for `beacon` and `page_views`), `#[section(default = expr)]` for fields without env (used for `tracking_codes`). A field type read from env needs `FromStr` with a `Display` error (`TrackingStorage`). The derive generates `Default`, so do not derive it yourself.
- Apps override fields with `config.section_mut::<simplestats::Config>()` in `with_config` (runs after all providers).
- The app's key (visitor hash salt) is `laravel::config().app.key: Option<String>` (the raw `base64:...` string, same as PHP `config('app.key')`), the own domain comes from `config.app.url: String`, the environment from `config.app.env` (`is_local()`, `is_production()`).

### (a) Middleware from the package (verified in test app)

```rust
use laravel::http::{Next, Request, Response, middleware};

#[middleware]
pub async fn check_tracking(config: Section<Config>, request: Request, next: Next) -> Response {
    // injected arguments (Section<T>, Inject<T>, Auth<U>, Session) go BEFORE request
    next.run(request).await
}

// in register():
app.middleware().web(|web| { web.append(check_tracking); });
app.middleware().api(|api| { api.append(check_tracking); });
```

A middleware that never fails returns `Response`; otherwise `laravel::Result<Response>`. Group middleware run after `StartSession` in `web`, so the session and the user are available there; in `api` there is no session (`request.session()` returns `Err`). Apps can remove it with `web.remove::<check_tracking>()`. Useful request accessors: `request.header("name") -> Option<&str>`, `request.uri().path()`, `request.uri().query()`, `request.method()`, `request.headers()` (`HeaderMap`, works directly with `rules::page_view::Headers`).

Routes (beacon): `app.routing().web(|route| { route.get("/assets/v", handler); })`, handlers must be `pub`.

### (b) Generic listener on `Created<U>` (verified in test app)

```rust
pub(crate) fn register<U: TrackablePerson>(app: &mut Registrar) {
    app.events().listen(user_created::<U>);
}

async fn user_created<U: TrackablePerson>(event: laravel::event::Event<Created<U>>) {
    let user: &U = &event.model;
}
```

- `Created<M> { pub model: M }`, `Updated<M> { pub model: M, pub changes: Changes<M> }`, both in `laravel::model`. The provider stores the monomorphized fn as `fn(&mut Registrar)` (`self.typed.push(tracking::users::register::<U>)`).
- A listener may take injected arguments after the event (`Section<Config>`, `Inject<T>`).
- A listener error fails the `create!` of the host app (dispatch returns the first listener error), and a panic in a listener unwinds into it (outside a transaction) or becomes its `AfterCommitError`. Tracking listeners must therefore never return `Err` and wrap their body in `tracking::catch_panic`: report (`laravel::report(error)`) and skip.
- Inside a DB transaction, listeners run after commit (default). Outside one, they run inline before `create!` returns (seen in the log: the listener ran before the middleware's after-part).
- Do not also mark the function `#[listener]` (it would run twice once discovered).

### (c) Session and cache from package middleware (verified in test app)

```rust
let session: Option<laravel::session::Session> = request.session().ok().cloned(); // clones share the store
let count: Option<u64> = session.get("simplestats.visitor");   // dot-notation keys
session.put("simplestats.visitor", value);                       // any Serialize
session.forget("key"); session.pull::<T>("key"); session.has("key"); session.id();

laravel::cache::put("key", value, 5.minutes()).await?;          // laravel::time::ToSpan for 5.minutes()
let v: Option<String> = laravel::cache::get("key").await?;
laravel::cache::add("key", true, 1.day()).await?;               // atomic, returns bool
laravel::cache::store("name")?.get(..)                           // another store
```

Verified: a counter in the session increased across requests with a cookie jar, and kept increasing after a login regenerated the session id. Cache put/get with the app's `database` store worked. Changes to the session are saved by `StartSession` after the response, so writing after `next.run()` is fine. The cache is a JSON-serializing store; `get` errors (not `None`) on a value of another shape.

### (d) A job of the package crate runs in the app's worker (verified in test app)

```rust
#[derive(Queueable)]                     // fields must be Serialize/Deserialize-able (serde_json::Value is fine)
pub struct SendApiRequest { pub endpoint: Endpoint, pub payload: Value }

#[job(name = "simplestats.send_api_request", tries = 15)]
impl SendApiRequest {
    async fn handle(self, config: Section<Config>, attempt: &Attempt) { /* () or laravel::Result<()> */ }
}

job.dispatch().on_queue(&config.queue).await?;   // -> JobId; also .on_connection(..), .delay(..)
```

- Jobs register through `inventory` into a global registry keyed by name, so nothing is registered in the provider. Verified: a job dispatched from package middleware was picked up by `cargo run -- queue:work --stop-when-empty` of the app and ran (`job=simplestats.spike_job ... SPIKE job ran`).
- Always give an explicit `name = "simplestats.<snake>"`: the default name is the module path, which changes when code moves.
- `Attempt`: `number()` (1-based), `release(delay)` (counts toward `tries`; the `sync` connection never reruns it), `delete()`, `fail(err)`. They apply when `handle` returns `Ok`.
- In tests jobs run on `sync` unless `queue::fake()` is used.

### (e) Login detection without a Login event (verified in test app)

The framework has no login event (`Auth::login` and `Auth::attempt` only regenerate the session and write the user into it). The session guard stores the user under `_auth.web` (`{id, fingerprint}`), so `_auth.web.id` (dot path; the framework's `USER_ID_KEY`, not re-exported by `laravel`) is the user's id as JSON, without knowing the user type:

```rust
let session = request.session().ok().cloned();          // before next.run, the request is consumed by it
let before: Option<serde_json::Value> = session.as_ref().and_then(|s| s.get("_auth.web.id"));
let response = next.run(request).await;
let after: Option<serde_json::Value> = session.as_ref().and_then(|s| s.get("_auth.web.id"));
let logged_in = after.is_some() && after != before;
```

Verified with a temporary `/login` route that created a user and called `Auth::<User>::login`: `before=None after=Some(Number(1)) logged_in=true regenerated=true`; the next request with the same cookie showed `before=Some(1) after=Some(1) logged_in=false`. Session id regeneration does not matter, because the cloned `Session` handle shares the same store (`Arc<Mutex<Store>>`), only its id changes.

Since the review this lives in `tracking::remember_session_user` (always appended to `web`), not in `check_tracking`, so session logins are seen whatever `middleware_groups` says. When `check_tracking` runs around it (default order: `middleware::register` appends first, so it is the outer one), the login is handed over through the visit scope (`visit::hand_over_login`) and `check_tracking` sends it after the visitor; otherwise `remember_session_user` sends it itself. Only one of the two ever detects, so a login is never tracked twice.

Caveats for B:
- `_auth.web.id` is an internal key of laravel-rust-http (`pub const USER_ID_KEY` there, but not exported through `laravel`); a framework update could rename it. A test in the test app should cover it.
- A login through the remember cookie happens lazily when something resolves the user; if that is the handler, it shows up as a login too (Laravel fires `Login` there as well).
- Only session logins are seen. Token/API logins need the public `track_login` API from the plan.
- To load the user model for the payload B needs the user type, e.g. through the typed registration (`track_users::<U>()`) storing a resolver, or by sending just the id.

### HTTP client

```rust
use laravel::http::client;
client::base_url(&config.api_url)            // joins base and path with exactly one slash
    .token(token)                             // Authorization: Bearer
    .header("X-SimpleStats-Client-Version", VERSION)
    .accept_json()
    .timeout(5.seconds())
    .post("stats-visitor").json(&payload).await   // Result<client::Response, client::Error>
```

`Response`: `status().as_u16()`, `successful()`, `client_error()`, `server_error()`, `json::<T>()`, `text()`. 4xx/5xx are `Ok(response)`; `Err` is connection/timeout. Tests: `let http = client::fake().with("simplestats.test/*", json!({..}) | 422 | client::failed_connection())`, then `http.assert_sent(|r| r.url() == .. && r.has_header(..) && r.data() == json!(..))`, keep the handle alive.

### SendApiRequest behaviour (tested)

Same as laravel-client: 2xx calls `api::succeeded(endpoint, &body)`; 4xx except 429 logs a warning ("rejected, not retried") and deletes the job; at attempt 15 logs and deletes; otherwise logs the response (only with `log_errors`, never for connection errors) and releases with backoff 5s, 10s, 60s, 600s, 1h, 12h, 24h (last repeats). `api::dispatch` never fails (push errors are reported) and does nothing while `enabled = false` or the token is empty.

Extension point for skip hints and other response data: fill the `match` in `api/response.rs` (`succeeded(endpoint, &Value)`). Page views use their own job (`SendPageViews`) and read `pause` there.

### Testing the package

`tests/common/mod.rs` builds an app with `Application::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_envs([..]).with_providers(..)`, used as `#[laravel::test(app = common::create)]`. Fakes (`queue::fake()`, `client::fake()`) need the app context: take the `app: Application` argument, and run package code that needs the context in `app.scope(async || ..).await`. A job is tested with `app.job(job).attempt(n).await.assert_released_after(5.seconds()) / assert_deleted() / assert_succeeded()`.

## Tracking

Ports `SimplestatsClient::trackUser/trackLogin/trackPayment/trackCustomEvent/trackCustomProperties`, the observers, `UserLoginListener`, `StoreVisitorProperties` and `CustomPropertiesResolver`. Payloads are field-for-field the laravel-client ones (verified against a local listener with test app 2: register, login, checkout).

```rust
providers.add(
    simplestats::SimplestatsServiceProvider::new()
        .track_users::<User>()                     // Created<User> = registration, session logins of User
        .track_payments::<Payment>()               // Created<Payment> = payment
        .resolve_visitor_properties(AbTestVariant), // optional
);

impl simplestats::TrackablePerson for User {}      // every method has a default
impl simplestats::TrackablePayment for Payment {
    async fn tracking_person(&self) -> laravel::Result<simplestats::Person> {
        Ok(simplestats::Person::from(&User::find_or_fail(self.user_id).await?))
    }
    fn tracking_gross(&self) -> f64 { self.gross as f64 }  // cents
    fn tracking_net(&self) -> f64 { self.net as f64 }
    fn tracking_currency(&self) -> String { self.currency.clone() }
}

simplestats::track_login(&user).await;                                   // token / API logins
simplestats::track_custom_event("order-1", "order_shipped", &user).await;
simplestats::track_custom_properties([("plan", "pro")], simplestats::Visitor::current().unwrap()).await;
```

How it works:
- Both traits require `laravel::model::Model`. Default key: the model's key column read through the public `M::META.columns` field values (JSON number for integer keys, string otherwise). Default time: the `META.created_at` column, else `laravel::now()`.
- Condition variants: instead of separate `...WithCondition` traits, `passes_tracking_condition()` (default `true`) and `tracking_condition_changed(&Changes<Self>)` (default `false`, the `watchTrackingFields` + `wasChanged` pair). The listeners always listen to `Created<T>` and `Updated<T>`; an update tracks only when a watched column changed and the condition passes.
- `add_login` on a conditional registration: listeners have no request, so the `remember_session_user` middleware (appended to `web`) keeps the session user id (`_auth.web.id`) of the request start in a tokio task-local around `next.run()` (not in the framework's context: hidden context is copied into every job the request queues, where a worker would then see a logged-in user); the `Updated<U>` listener compares it with the user's key. Known limit: a task the handler spawns itself (`laravel::task::spawn`, `dispatch_background`) does not inherit the task-local, so a user verified there gets `add_login: false`; the usual inline update (or one at transaction commit) works.
- `track_session_login(user_id)`: the provider stores `logins::session_login::<U>` in `tracking::Registry`, bound with `app.instance`, resolved via `laravel::resolve`. The user is loaded with the query builder (`db::table(U::META.table).filter(col(key).eq(key)).first::<U>()`, on `META.connection`), because `U::find` is an inherent method of the concrete model. The id string is parsed as JSON first (`"1"` -> `1`), then as a string key. Users whose condition fails are skipped, like `UserLoginListener`.
- Listeners and all public functions never return errors: a failing `tracking_person`, `tracking_properties`, visitor resolver or app event listener is reported (`laravel::report`) and tracking continues (payment without attribution, registration without properties). A panic in the application's trait methods inside the listeners, the session login lookup or the visitor resolver is caught (`tracking::catch_panic`, a `catch_unwind` around each poll, no `futures` dependency) and reported; that event is skipped.
- A `tracking_key` that is null or an empty string (only possible with an override, every built-in key type gives a number or a string) is reported and the registration or payment skipped (`has_usable_key`), instead of a payload the API rejects every time. There is no check at registration: the key type is known, but its value only per model.
- Properties: `limits::cap_properties` drops null and nested values (the backend drops them too), trims leading PHP whitespace and cuts names and texts to 252 characters (lossless, the backend cuts there) and keeps at most 50 (the API's `max:50`, otherwise the whole payload is rejected). A registration keeps the user's own properties first, then the visitor's. `track_custom_properties` sends nothing when no property is left (the API requires one).
- `send()` dispatches the `events::*Tracked` event (payload only), then `api::dispatch`. Nothing is sent and no event dispatched while `enabled = false`.
- Transactions: `send()`'s event dispatch plus push, and `api::dispatch`'s push on its own, run inside our own `laravel::db::after_commit` callback that reports every error and returns `Ok`. Without it the framework holds the event's listeners and the job push until the commit and turns their failure into an `AfterCommitError` of the application's committed transaction (`laravel-rust-core` `db/callbacks.rs`, `queue/dispatch.rs`). Tested in `tests/tracking.rs` (`never_fails_the_applications_transaction`, verified to fail without the wrapper).
- The still pending visitor of the request is not part of the event's transaction: the storage already marks it as tracked for the day, so a rollback would lose it. `queue_pending_visitor` probes for a transaction (an `after_commit` callback that does not run right away) and then queues the visitor in a `laravel::task::background` task (outside any transaction). The event's after-commit work awaits a oneshot from that task before its own push, so the visitor still precedes the event. The request never awaits it: with SQLite and the database queue the push needs the write lock the open transaction holds. When `background` refuses (shutdown), the visitor follows the transaction as before. Tested by `keeps_the_visitor_of_an_event_whose_transaction_rolled_back` and `queues_the_visitor_before_an_event_of_a_committed_transaction`.
- Times: `format_time(Timestamp)` = `to_zoned_datetime(UTC).strftime("%Y-%m-%d %H:%M:%S %:z")` (`2026-12-01 19:30:00 +00:00`). Amounts are sent as JSON integers when whole.
- Tests: `tests/tracking.rs`, own app builder with `DATABASE_URL=sqlite::memory:`, `refresh_database()` and fixture migrations in `tests/fixtures/migrations` (users, payments), `queue::fake()` + `event::fake().only::<T>()`.

Deviations from laravel-client:
- No `ResolvesUserCustomProperties` class/config: user properties are `TrackablePerson::tracking_properties()` (async). The visitor resolver is a trait registered with the builder (`resolve_visitor_properties`), not a config class name, and gets the request headers instead of the `Request`.
- No `...WithCondition` traits (see above). No `Visitor implements TrackablePerson`: a visitor is `Person::Visitor` / `simplestats::Visitor`; "is this the user model" is decided by type (`Person::User`) instead of `config('...tracking_types.user.model')`.
- `TrackablePayment::tracking_person` is async and fallible (it usually loads a relation). On error the payment is still sent, without `stats_user_id`/`visitor_hash` (PHP would throw from the observer and fail the save).
- `trackCustomEvent` takes a required person (no deprecated `$user` alias). Custom properties take any `IntoIterator<Item = (K: Into<String>, V: Into<Value>)>`.
- Events carry only `payload` (no model, the types are generic). `VisitorTracked` is defined here for the visitor middleware to dispatch.
- No payment-provider adapters (Cashier, Paddle, ...), as planned.
- Empty `properties` are sent as `{}` (PHP sends `[]`); the backend reads both as an empty array.

## Visitor middleware

Port of laravel-client `CheckTracking`, `Storage/*`, `SkipRules`, the beacon controllers and route file, the visitor part of `SimplestatsClient` and `SendApiRequest::succeeded()`.

Flow of `middleware::check_tracking` (appended to each group in `middleware_groups`, `web` and/or `api`):

1. Before `next.run()`: request time (`laravel::now()`, UTC) and day, IP (`ip::resolve`), visitor hash (`rules::visitor_hash` with `config().app.key`), session handle, `RequestInfo` (method, path, host, decoded query pairs, header clone, session-cookie presence), beacon context.
2. `should_track()` = laravel-client `doTracking()`: GET, not session storage without a session (`Storage::Session(None)`, the `api` group; deliberate improvement over PHP, which tracks every such request as a new visitor), not a hotlinked beacon, page/path not in `except`, IP not blocked, not speculative (`Sec-Purpose`/`Purpose`/`X-Moz`), not an unforwarded background request (`Sec-Fetch-Dest: empty` while the beacon is on), user agent present, no inconsistent Chromium headers, not already in the tracking storage, not a bot (detector last).
3. Skip hint for the referer: store `{skipped: true}` without anchor, send nothing, no page views. Otherwise, in production, a tracked visitor with a non-public IP logs the untrusted-proxy warning (`ip::warn_about_private_ip`, at most once an hour per process, static `AtomicI64`).
4. Otherwise build `TrackingData` (tracking codes from query, `X-<param>` header (underscores as dashes), beacon referer query; referer from `document_referer` / `X-Document-Referer` / `Referer`, own domains = `APP_URL` + `own_domains`; entry page = `?page=/...` / `X-Page` / beacon referer path / request path; visitor properties from B's `resolve_visitor_properties`), store it with `anchor_hash` + `anchor_day`.
5. `next.run()` inside `visit::scope(context_hash, session, pending_visitor)` (tokio task-local), so B's `Created<U>` listener sees `current_visitor_hash()` and the session-backed storage. The visitor payload stays pending in that scope: `tracking::send` (the choke point of user, login, payment and custom event jobs) first queues a still-pending visitor (`flush_pending_visitor`, dispatches `VisitorTracked` once), so the visitor job always precedes the other jobs of the same request.
6. After: a visitor that is still pending is dropped for status >= 400 (its storage entry is forgotten). A visitor already queued by an event of the handler stays sent, even on an error response. Page views: `page_views::qualifies` / `qualifies_ping` (beacon or forwarded page) and `page_views::record(anchor_hash, page, unix_seconds)` when the anchor is from today. Then the still pending visitor (status < 400) and a login handed over by `remember_session_user` are sent by one sequential future (`send_after_response`: a fresh `visit::scope` with the visitor as pending payload, `flush_pending_visitor`, then `track_session_login`), passed to `tracking::after_response`.

`tracking::after_response(work)`: when `laravel::foundation::host()` is `Server`, the work goes to `laravel::task::background` (shares the request's context, errors and panics reported, graceful shutdown waits for it, runs outside any transaction), so the queue push and the login's user lookup leave the response path like PHP's deferred callbacks. Elsewhere (tests, where `host()` is `None`; commands) and when `background` refuses (shutdown), it runs inline. The work sits in a `Mutex<Option<..>>` slot so a refused `background` call can still run it. The tokio task-local of `visit::scope` does not cross into the spawned task, which is why `send_after_response` opens its own scope. Not unit-testable (no server host in tests); verified with the smoke test in test app 2. A visitor's next request could in theory track an event before this push finished; PHP's deferred callbacks have the same window.

Headers are read through `RequestInfo::header`, which uses `String::from_utf8_lossy` (`HeaderValue::to_str` rejects obs-text, which would drop the user agent and with it the visitor). The user agent stays PHP-`urlencode`d.

Storage (`visit::Storage`): session key `simplestats.tracking` (one entry per session, hash ignored, like PHP) or cache key `simplestats:tracking:<hash>` until UTC midnight in the default cache store. The public contract fns (`tracking_data`, `is_tracked`, `store_properties`) pick the session from the task-local, so with session storage they only find data inside a request. Store errors are reported and read as "nothing stored".

Beacon: `GET /<path>` (pixel, `image/gif`, `no-store`) in the `web` routes when `web` is the first group; when `api` is first, as a group-less route with `check_tracking` attached directly (see deviations). `GET /<path>.js` (from `middleware/beacon.js`, fallback endpoint from `APP_URL`, `public, max-age=3600`) group-less, so loading it never counts.

Skip hints: `api::succeeded(Endpoint::Visitor, body)` calls `skip_rules::remember(body["skip"])`; only type `referer`, ttl capped at 7 days, keys `simplestats:skip:referer:<sha256 prefix>`, the referer and its parent domains are checked with one `cache::many` read. The host comes from the visitor, so a host over 253 bytes does no lookup and only its last 10 labels count.

Limits (`limits.rs`): tracking codes, referer and entry page are cut to 255 bytes at a character boundary before they are stored and sent (ASCII values stay exactly what the backend stores, 252 characters plus "..."). The default session driver is the 4 KB cookie, and a link with long multibyte UTMs would otherwise make the session unsavable for the day (login, CSRF). The user agent is bounded by the bot rule (over 1024 bytes counts as bot). A forwarded page (`?page=` / `X-Page`) is judged by `except`, the extension check and the page view rules without its query and fragment (`view_page`); the entry page keeps it, like laravel-client.

Tests: `tests/visitor_tracking.rs`, `tests/beacon.rs`, unit tests in `middleware/*`. Test-client gotchas: requests come from `127.0.0.1` (use `with_ip`), and the client always sends `Sec-Fetch-Site: same-origin`, so the host-comparison fallback of `is_cross_site` is only unit-tested. Verified in test app 1 against a local fake API (`QUEUE_CONNECTION=sync`, cache storage, beacon on): one `/stats-visitor` per visitor and day with UTMs, referer and entry page; Googlebot, curl, HeadlessChrome, prefetch, Chrome without Sec-Fetch headers, `except` paths, a spam referer after the skip hint and a hotlinked beacon sent nothing; the beacon (with `document_referer` and the embedding page's UTMs) and its script worked.

Deviations from laravel-client:
- The visitor job is queued after the response (only for status < 400; in the server through `task::background`, off the response path), or earlier as soon as the handler tracks a registration, login, payment or custom event, instead of PHP's deferred callback registered before the handler. The order matches PHP (visitor first). One difference: PHP drops all deferred jobs of a 4xx/5xx response, here a handler that tracked an event before failing has already queued it, and its visitor with it, so the event stays linkable.
- `X-Forwarded-For` only counts through the framework: laravel-rust strips forwarded headers from untrusted peers (`TrustProxies::Unset` by default, except on Laravel Cloud) and puts the client of a trusted proxy into `request.ip()`. Reading raw `X-Forwarded-For` ourselves would make the IP spoofable, so the README's installation tells apps to call `middleware.trust_proxies([...])`, production logs the untrusted-proxy warning, and the status command shows a hint. `CF-Connecting-IP`, `True-Client-IP` and `X-Real-IP` are read as in PHP. `64:ff9b::/96` (NAT64) counts as non-public like PHP's filter.
- `blocked_ips` CIDR ranges also work for IPv6 (PHP: IPv4 only). Plain addresses are compared parsed (`2001:DB8::1` blocks `2001:db8::1`), PHP compares the strings.
- Skip hints and cache tracking storage use the app's default cache store (no `file` store exists in the framework). With the `memory` store, web server and a separate queue worker do not share skip hints (fail-open, they only save requests).
- Day and time are UTC (the framework clock has no app timezone); PHP uses `app.timezone` (default UTC as well).
- When `api` is the first middleware group, the pixel is registered without the `/api` prefix and with the middleware attached to the route (the framework's api group is empty by default, so nothing else differs).
- The user agent in `TrackingData` and payloads stays PHP-`urlencode`d on purpose: it is the wire format of all clients, the backend `urldecode`s it (`StatsVisitorController`, `StatsUserController`, `HasStatsTracking`), php-client does the same.
- Authenticated routes are not excluded from page views (see page views section); Livewire/Turbo/htmx signals are C's.
- The `api` group + session storage warning is logged at register time (such requests are skipped, see step 2); the PHP checks for an `array` cache driver and the beacon-path-in-`except` warning are not ported.

## Page views

Flow: the middleware calls `page_views::qualifies(method, request_headers, path, status, response_headers)` (or `qualifies_ping(method, request_headers, page, status)` for beacon requests and forwarded pages, whose own response is a pixel or JSON) after `next.run()`, and `page_views::record(visitor_hash, page, at_unix_seconds)` when it counts. Both return early unless page views are on (`enabled`, `page_views.enabled`, default queue connection not `sync`) and, for `record`, an API token is set.

- **Buffer** (`buffer.rs`): `PageViewBuffer` (a `Mutex<State>` plus the pause and report atomics), bound with `app.instance` by `page_views::bind` whether or not tracking is on (a queued `SendPageViews` still reads the pause), so every `Application` in a process has its own. The middleware resolves it in `page_views::record`, the tick and the job take `Inject<PageViewBuffer>`. A view the full buffer drops is checked before the visitor is counted, so it does not count toward the dedup and the daily cap. Entries are aggregated per `(h, t, p)`, `t` = request time floored to the minute (Unix seconds, UTC), `n` capped at 1000 (API limit). At most 10,000 distinct entries; views of new entries beyond that are dropped until the next flush. The page is cut at `?`/`#`, must start with `/`, is normalized with `rules::page_path` and cut at 255 chars.
- **Dedup and cap** (laravel-client `PageViewState`): per visitor hash and UTC day, a repeat of the last counted page does not count, and at most 100 views a day count. Kept in the same in-process state (hash of the last page, never the path), at most 50,000 visitors (older days are pruned first, then everything is dropped).
- **Flush**: a tick `simplestats:flush-page-views` (`app.ticks().every(60.seconds(), ..).when(|host| host.is_server()).run_on_shutdown()`), registered only when page views are on at boot. Ticks run in `serve` and in `queue:work`, never in other commands or tests (tests call `app.tick(name)`). The tick seals all entries into batches of at most 1000 views, each with a `uuid7` batch id generated once at sealing, and dispatches them as `SendPageViews` on `config.queue`. A batch is removed from the pending queue only after its push succeeded, so a failed push or one cut off by the shutdown deadline stays pending with the same id and is pushed on the next tick; pending views are capped at 10,000 (oldest batches dropped). Push errors are reported at most once per 5 minutes. `run_on_shutdown` sends what a stopping server still holds (after in-flight requests finished).
- **Job** `SendPageViews` (`simplestats.send_page_views`, tries 9, backoff 5s, 10s, 60s, 600s, 1h, 3h, 6h, 12h, about 22 h, well below the API's 72 h batch id memory): payload `{batch_id, views: [{h, t, n, p}], meta: {mode: "worker"}}` (`worker` is what the backend accepts besides `direct`, and what laravel-client sends for buffered batches). 2xx reads `pause`; 4xx except 429 drops; otherwise release with backoff, `log_errors` as `SendApiRequest`. The batch id is a job field, so every retry and redelivery carries the same id.
- **Pause**: a `pause` (seconds, clamped to 1 s .. 1 day) is written to the default cache store (`simplestats:page_views:paused_until`, Unix seconds) and to an in-process atomic, and clears the buffer. The job runs in a queue worker, the buffer lives in the server, so the server learns about it from the cache on its next tick (at most a minute later); a paused tick drops the buffer. `record` checks the in-process value only (it is synchronous). Without a shared cache store the pause only holds in the worker process (fail-open, like laravel-client).

Deviations from laravel-client:

- Views are buffered in the web server process and sent by a tick, not merged into a queue-worker buffer. There is no `direct` mode, no per-view job, no worker heartbeat and no pcntl check; each server process sends its own batches.
- Authenticated routes are **not** excluded: laravel-client skips routes with `Authenticate` middleware (gathered from the router), the framework exposes no route middleware list (`CurrentRoute` has handler, uri, domain, params only). Apps exclude such paths with `except`.
- The dedup and daily cap live in process memory (not in the session or cache) and use the UTC day; with several server processes a visitor may get a few more views than the cap, and a repeat across processes may count.
- Only the `sync` driver turns page views off (Rust has no `deferred`/`background` drivers).

## Commands

`simplestats:status [--skip-api]` (command struct `StatusCommand`, registered with `app.commands().add::<StatusCommand>()` instead of `app.discover(..)`, which would also discover `#[listener]` functions). Exit status 1 when an error line was printed. Lines: tracking enabled, API token set or missing, queue connection (default connection, its driver, `config.queue`), bot detection (info only: "heuristic" by default, "device detector" with the `bot-detection` feature, with a hint to the README), trusted proxies (a hint only: the `TrustProxies` value lives in the HTTP kernel, built in `foundation::build`, not reachable from a command; `config().app.laravel_cloud` is shown because the framework trusts every proxy there), page views (disabled / off on the `sync` queue / enabled, then how they are sent, pending jobs via `queue::manager().sizes(connection, queue)` and an active pause from the cache), and the API check: `POST stats-views` with `{batch_id, views: []}`, where 422 means reachable and token valid (validation runs after authentication and the event limit), 2xx with `pause` means limit reached, 429 rate limited, 401/403 token rejected, 404 outdated server, connection error not reachable.

Deviation from laravel-client: no "Payments" line (no payment providers; the typed registrations are not visible to the command), and no worker heartbeat line (no queue-worker buffer).

## Bot detection: `ua-detector` (decision)

`ua-detector` sits behind the opt-in Cargo feature `bot-detection` (not in `default`, the crate stays free of LGPL code by default). Without it `rules::bot` uses a dependency-free heuristic: empty UA, the `headless` token, named bots and specific library signatures as substrings (`BOT_SIGNATURES`: googlebot, bingbot, ..., python-requests, go-http-client, java/, ...), generic tokens as whole words only (`BOT_WORDS`: bot, crawler, spider, preview, monitor, curl, wget, okhttp, ..., split on non-alphanumerics, so `CUBOT_X30` or `CUBOT C30` are no bots), an unlisted `<name>bot/<version>`, and anything that neither starts with `Mozilla/` or `Opera/` nor carries a native app stack (`CFNetwork/` for iOS, `Dalvik/` for Android, which Matomo counts as mobile apps). User agents longer than 1024 bytes (`MAX_USER_AGENT_LENGTH`) are bots in both modes before anything parses them, so long random strings cannot fill the detector's answer cache. The php-client vectors run under `--features bot-detection`, the fallback vectors by default; CI runs `cargo test` and `cargo test --features bot-detection`. With the feature, the middleware calls the detector through `laravel::task::spawn_blocking` and only after all cheap checks.

Candidates on crates.io (2026-12-01):

| Crate | State | Verdict |
| --- | --- | --- |
| `ua-detector` 0.4 | redirection.io, 5 releases Sep to Nov 2026, MSRV 1.85, embedded database written against Matomo device-detector's 38k fixtures, client kinds (browser, mobile app, library, feed reader, ...), `is_headless()`, answer cache | **chosen** |
| `device-detector-rs` 0.1.1 | one release day, no repository, needs Matomo's regex YAML directory at runtime | no: customers would have to ship Matomo's files |
| `device-detector` 0.1.0 | 2021, Matomo 4.2.3 | unmaintained |
| `isbot` 0.1.3 | 2022, pattern list only | cannot tell "neither browser nor mobile app" |
| `crawler-user-agents`, `botagent` | lists only / tiny | same limitation |

`rules::bot::is_bot(Option<&str>)` matches php-client `Bot::isBot`: empty is a bot; a detected bot is a bot; headless (`detection.is_headless()` or the `headless` token in any case) is a bot; anything whose client kind is not `Browser` or `MobileApp` (or that nothing detects) is a bot. All php-client `BotTest` vectors pass.

Trade-offs:
- Licence: `ua-detector` is LGPL-3.0-or-later (like Matomo's library that the PHP clients use). Our crate stays MIT, but apps statically link an LGPL crate; for server software that is not distributed this has no practical effect, for distributed binaries LGPL relinking terms apply. Mention it in the README.
- Not byte-identical to Matomo: it is a reimplementation tested against Matomo's fixtures, so verdicts can differ for rare user agents. The PHP-side `Bot::fingerprint()` cache idea is not needed (the detector keeps its own answer cache).
- Cost: building the shared detector (`ua_detector::shared()`, warms common user agents, 20k answer cache) takes seconds and noticeable memory; the bot unit test takes about 8 s with `opt-level = 3`, much longer unoptimized. In production the tick `simplestats:warm-bot-detection` (`.immediately().when(is_server)`, every 24 h, later runs return at once) builds it on a detached thread (a blocking task would hold up the shutdown of a server stopped right after start), so queue workers and commands never pay for it (`rules::bot::register_warmup`). The middleware calls `is_bot` only when it would track, never on every request.
- Size: about 1 MB of embedded rules in the binary.

## Deviations from the plan and from laravel-client

- Config lists (`except`, `own_domains`, `blocked_ips`, `middleware_groups`) and `tracking_storage` can also be set from env (`SIMPLESTATS_EXCEPT`, `SIMPLESTATS_OWN_DOMAINS`, `SIMPLESTATS_BLOCKED_IPS`, `SIMPLESTATS_MIDDLEWARE_GROUPS`, `SIMPLESTATS_TRACKING_STORAGE`), comma-separated; PHP only has them in the config file. Env names of the PHP keys are unchanged.
- `beacon` and `page_views` are nested structs (`config.beacon.path`, `config.page_views.enabled`), like the PHP arrays.
- `tracking_types` and `custom_properties_resolvers` are no config keys: the user and payment types are registered through the provider builder (`track_users::<U>()`, `track_payments::<P>()`), see "Tracking" for the resolvers.
- `api::dispatch` also skips when the API token is empty (PHP would send and get a 401, then drop).
- The job carries an `Endpoint` enum (serialized as `"stats-visitor"`, ...) instead of a free route string.
- `TrackablePerson` is a placeholder trait without methods; B defines its data methods.
- `tracking_codes::resolve` takes decoded query pairs; a repeated name keeps its last value and `name[]=` never matches (PHP semantics).
