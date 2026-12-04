# SimpleStats for Laravel Rust

[![Crates.io](https://img.shields.io/crates/v/simplestats-laravel-rust-client.svg?style=flat-square)](https://crates.io/crates/simplestats-laravel-rust-client)
[![Docs.rs](https://img.shields.io/docsrs/simplestats-laravel-rust-client?style=flat-square)](https://docs.rs/simplestats-laravel-rust-client)
[![Tests](https://github.com/simplestats-io/laravel-rust-client/actions/workflows/tests.yml/badge.svg?branch=main)](https://github.com/simplestats-io/laravel-rust-client/actions/workflows/tests.yml)
[![License](https://img.shields.io/crates/l/simplestats-laravel-rust-client.svg?style=flat-square)](LICENSE)

This is the official client for [Laravel Rust](https://laravel.com/rust) to send tracking data to [https://simplestats.io](https://simplestats.io).

## Introduction

_**SimpleStats**_ is server-side **analytics for Laravel** that follows the whole funnel: from the first **visit**, through **registration**, to every **payment**, tied back to the [UTM](https://en.wikipedia.org/wiki/UTM_parameters) source or referrer that caused it. So you see not just traffic, but which **channels** actually drive **revenue**.

This crate brings it to apps built on Laravel Rust. It tracks the same data as our [PHP client](https://github.com/simplestats-io/laravel-client) and sends it to the same dashboard:

- **Visitors**, once per day, with UTM parameters, referrer, entry page, country and device.
- **Registrations** and **logins**, linked to the channel the user came from.
- **Payments**, one-time and recurring (MRR / ARR), attributed to the user's original channel.
- **Page views**, with views per visitor, bounce rate and top pages.
- **Custom events** and **custom properties** of users and visitors.

Everything runs on your server: no JavaScript snippet, no cookies of its own, no stored IP addresses, and ad blockers never see it.

![screenshot](https://simplestats.io/images/screenshot.png)

## Requirements

- Laravel Rust 0.2 (`laravel-rust` crate). Use version 1.0 of this package with Laravel Rust 0.1.
- Rust 1.99 or later
- A queue connection other than `sync` for page views (see [Queue](#queue))
- A SimpleStats project and its API token

## Installation

Create a Laravel Rust app if you don't have one yet:

```bash
laravel new my-app --rust
```

Add the crate:

```bash
cargo add simplestats-laravel-rust-client
```

The crate is called `simplestats` in your code.

### Register the service provider

Add the provider in `src/app.rs` and tell it which model your users are:

```rust
// src/app.rs
use crate::models::User;

Application::configure()
    .with_providers(|providers| {
        providers.add(simplestats::SimplestatsServiceProvider::new().track_users::<User>());
    })
```

Then implement the `TrackablePerson` trait on that model. Every method has a default, so one line is enough:

```rust
// src/models/user.rs
impl simplestats::TrackablePerson for User {}
```

### Add your API token

Create a project on [simplestats.io](https://simplestats.io) and put its API token into your `.env`:

```bash
SIMPLESTATS_API_TOKEN=your-project-token
```

### Trust your reverse proxy

Skip this step if your app answers requests directly or runs on Laravel Cloud. Behind nginx (Forge, Ploi), Docker, a load balancer or any other reverse proxy, tell Laravel Rust which proxy to trust in `src/app.rs`:

```rust
Application::configure()
    .with_middleware(|middleware, _| {
        middleware.trust_proxies(["127.0.0.1", "10.0.0.0/8"]);
    })
```

List the addresses or networks of your proxies (`"*"` trusts every proxy, only safe when your proxy replaces any `X-Forwarded-For` header the client sent). Without it, Laravel Rust removes `X-Forwarded-For` from every request, so every visitor gets your proxy's IP address: visitors collapse into one, countries are wrong, and `SIMPLESTATS_BLOCKED_IPS` cannot tell them apart. In production the crate logs a warning (at most once an hour) when it tracks a visitor with a private IP address. `CF-Connecting-IP`, `True-Client-IP` and `X-Real-IP` are read without this setting, like in the PHP client. See [Trusting proxies](https://laravel.com/rust/docs/middleware#trusting-proxies).

That's it. From the next request on, visitors, page views, registrations and logins are tracked. Keep a queue worker running (see [Queue](#queue)) and check your setup with:

```bash
laravel simplestats:status
```

## Tracking Users

Every created user of the type you passed to `track_users::<User>()` is tracked as a registration, attributed to the visitor of the current request. Logins of that type through the session guard are detected by a small middleware in the `web` group, no code needed (also when `SIMPLESTATS_MIDDLEWARE_GROUPS` is `api` only).

The defaults of `TrackablePerson` use the model's key as id and its `created_at` as registration time. Override them if your model differs:

```rust
use laravel::time::Timestamp;
use serde_json::Value;

impl simplestats::TrackablePerson for User {
    fn tracking_key(&self) -> Value {
        Value::from(self.id)
    }

    fn tracking_time(&self) -> Timestamp {
        self.created_at
    }
}
```

### Logins Through API Tokens

The middleware only sees logins that happen in a session. Track token or API logins yourself:

```rust
simplestats::track_login(&user).await;
```

### Track a User Only Once a Condition Holds

To count a registration only after, for example, the email is verified, override `passes_tracking_condition` and `tracking_condition_changed`. A user created while the condition fails is tracked by the update that makes it pass, and its logins are skipped until then:

```rust
use laravel::model::Changes;

impl simplestats::TrackablePerson for User {
    fn passes_tracking_condition(&self) -> bool {
        self.email_verified_at.is_some()
    }

    fn tracking_condition_changed(&self, changes: &Changes<Self>) -> bool {
        changes.has(User::email_verified_at)
    }
}
```

Only updates that change a column the condition depends on can track the user, so other updates never track it twice.

## Tracking Payments

Laravel Rust has no Cashier, so there are no payment provider adapters. Implement the `TrackablePayment` trait on the model where you store your payments instead. That works with any provider: Stripe, Paddle, Mollie or your own invoicing.

Register the payment model with the provider:

```rust
// src/app.rs
providers.add(
    simplestats::SimplestatsServiceProvider::new()
        .track_users::<User>()
        .track_payments::<Payment>(),
);
```

And implement the trait. Amounts are in **cents** ($1 = 100), the currency is an **ISO-4217** code:

```rust
// src/models/payment.rs
use laravel::model::{Changes, model};
use laravel::time::Timestamp;
use simplestats::{Person, SubscriptionInterval, TrackablePayment, TrackingSubscription, Visitor};

use crate::models::User;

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
    // A user gets the payment attributed to its registration, a visitor (guest checkout) to its
    // visit.
    async fn tracking_person(&self) -> laravel::Result<Person> {
        match (self.user_id, &self.visitor_hash) {
            (Some(id), _) => Ok(Person::from(&User::find_or_fail(id).await?)),
            (None, Some(hash)) => Ok(Visitor::new(hash).into()),
            (None, None) => Err(laravel::Error::msg("payment without a person")),
        }
    }

    fn tracking_gross(&self) -> f64 {
        self.gross as f64
    }

    fn tracking_net(&self) -> f64 {
        self.net as f64
    }

    fn tracking_currency(&self) -> String {
        self.currency.clone()
    }

    // Optional: a recurring payment, for MRR and ARR. `None` (the default) is a one-time payment.
    fn tracking_subscription(&self) -> Option<TrackingSubscription> {
        self.plan.as_ref().map(|plan| TrackingSubscription {
            plan: Some(plan.clone()),
            interval: Some(SubscriptionInterval::Month),
        })
    }

    // Optional: wait until the payment is completed.
    fn passes_tracking_condition(&self) -> bool {
        self.status == "paid"
    }

    fn tracking_condition_changed(&self, changes: &Changes<Self>) -> bool {
        changes.has(Payment::status)
    }
}
```

`SubscriptionInterval` has `Month`, `Quarter` and `Year`. If your provider reports billing cycles like "3 months", `SubscriptionInterval::from_billing_cycle(Some("month"), 3)` maps them (`None` for cycles without a matching interval, which are then tracked as one-time payments).

`tracking_key` (default: the model's key) and `tracking_time` (default: `created_at`) can be overridden like on `TrackablePerson`. If `tracking_person` returns an error, the error is reported and the payment is still tracked, just without attribution.

To store the visitor of a guest checkout, take its hash from the current request with `simplestats::Visitor::current()` (`Some` when the middleware tracked a visitor in this request).

## Custom Events and Properties

Track any event of a user or visitor. The id makes the event unique, so a retry never counts it twice:

```rust
simplestats::track_custom_event(order.id.to_string(), "order_shipped", &user).await;
```

Attach custom properties to a user or visitor. Each name keeps one current value per person, values should be scalars (nested values and `null` are dropped, names and texts are cut to 252 characters, at most 50 properties per call are sent):

```rust
simplestats::track_custom_properties([("plan", "pro")], &user).await;

if let Some(visitor) = simplestats::Visitor::current() {
    simplestats::track_custom_properties([("newsletter", true)], visitor).await;
}
```

Properties of a visitor are inherited by a registration later in the same visit. Events and properties of a visitor that was never tracked (a bot, a blocked IP, an excluded path) are skipped.

### Properties Sent With the Registration

Return properties from `tracking_properties` and they are sent with the user's registration:

```rust
use serde_json::{Map, Value};

impl simplestats::TrackablePerson for User {
    async fn tracking_properties(&self) -> laravel::Result<Map<String, Value>> {
        Ok(Map::from_iter([("plan".to_owned(), Value::from(self.plan.clone()))]))
    }
}
```

### Properties Resolved for Every Visitor

A visitor properties resolver runs when a visitor is first tracked, for example to record an A/B test variant:

```rust
use laravel::http::HeaderMap;
use serde_json::{Map, Value};

struct AbTestVariant;

impl simplestats::ResolvesVisitorCustomProperties for AbTestVariant {
    async fn resolve(&self, headers: &HeaderMap) -> laravel::Result<Map<String, Value>> {
        let variant = if headers.contains_key("x-beta") { "B" } else { "A" };

        Ok(Map::from_iter([("ab_test".to_owned(), Value::from(variant))]))
    }
}

// src/app.rs
providers.add(
    simplestats::SimplestatsServiceProvider::new()
        .track_users::<User>()
        .resolve_visitor_properties(AbTestVariant),
);
```

A failing resolver never breaks your app: the error is reported and the visitor or user is tracked without the properties. The same holds for a panic in your `TrackablePerson` / `TrackablePayment` methods or the resolver: it is reported instead of unwinding into your `create!`, `update!` or request (with `panic = "abort"` nothing can catch it).

### Listening to Tracked Data

Right before a tracking request is queued, the crate dispatches an event with the exact payload: `VisitorTracked`, `UserTracked`, `LoginTracked`, `PaymentTracked`, `CustomEventTracked` and `CustomPropertiesTracked` in `simplestats::events`. Listen to them like to any other event:

```rust
use laravel::event::Event;

Application::configure()
    .with_events(|events, _config| {
        events.listen(async |event: Event<simplestats::events::PaymentTracked>| {
            tracing::info!(payload = %event.payload, "Payment sent to SimpleStats");
        });
    })
```

## Configuration

Every option has a default and an environment variable, so most apps only set the API token. These are all options with their defaults:

```bash
# SimpleStats is enabled by default. Disabling it stops all tracking.
SIMPLESTATS_ENABLED=true

# Paths that are never tracked, comma-separated. `*` matches anything.
SIMPLESTATS_EXCEPT=telescope*,horizon*,pulse*,admin*

# Your app's own domain (the host of APP_URL) is never recorded as a referer. List further
# domains that belong to the same project, e.g. a marketing site on Webflow or Next.js
# (www.my-app.com). They are not recorded as referers either, and beacon requests from their
# pages are counted, while beacon requests from any other site are ignored.
SIMPLESTATS_OWN_DOMAINS=

# IP addresses or CIDR ranges (IPv4 and IPv6) that are never tracked, comma-separated,
# e.g. 192.168.1.1,10.0.0.0/8,172.16.0.0/12
SIMPLESTATS_BLOCKED_IPS=

# If you are not told to change the API URL, keep the default. The API token is required, you
# get one after creating your team and project on https://simplestats.io. Without a token
# nothing is sent.
SIMPLESTATS_API_URL=https://simplestats.io/api/v1/
SIMPLESTATS_API_TOKEN=

# The queue the tracking API calls are dispatched to, so they never block a request.
SIMPLESTATS_QUEUE=default

# Log API error responses (4xx, 5xx) on every failed attempt. Transient errors like connection
# timeouts are only logged on the final attempt.
SIMPLESTATS_LOG_ERRORS=false

# The middleware group(s) the tracking middleware is appended to:
# - web     : classic server-rendered apps (Jinja views, Inertia)
# - api     : headless / SPA frontends that only ever hit your API
# - web,api : hybrid setups (e.g. server-rendered marketing pages + SPA dashboard)
SIMPLESTATS_MIDDLEWARE_GROUPS=web

# Where a visitor's attribution (UTMs, referer, entry page) is kept for the day.
# - session (default): in the visitor's session. Needs a session cookie and works in classic,
#   session-bound apps. Survives mobile IP changes because the cookie identifies the visitor.
# - cache: in your app's cache, keyed by a daily hash of IP + User-Agent. Works in stateless /
#   headless setups (token auth, SPA on a separate domain) without a session cookie. Loses
#   precision when the visitor's IP changes (mobile network switches), the same trade-off
#   privacy-first tools like Plausible and Fathom make.
# Requests without a session (the api group) are not tracked with `session`, so api-only setups
# need `cache`.
SIMPLESTATS_TRACKING_STORAGE=session

# Only needed for pages that never reach your app, see "Beacon" below.
SIMPLESTATS_BEACON_ENABLED=false
SIMPLESTATS_BEACON_PATH=assets/v

# Counts the pages each visitor opens, see "Page Views" below.
SIMPLESTATS_PAGE_VIEWS=true
```

Setting a list from the environment replaces its default. To extend a list or change the tracking codes, change the `simplestats::Config` section in `src/app.rs`:

```rust
Application::configure()
    .with_config(|config, _env| {
        let simplestats = config.section_mut::<simplestats::Config>();

        simplestats.except.extend(["dashboard*".to_owned(), "settings*".to_owned()]);
        simplestats.own_domains.push("www.my-app.com".to_owned());
    })
```

### Tracking Codes

The tracking codes and the query parameters read for each of them. The first non-empty parameter wins, and only the codes listed here are tracked:

| Code | Query parameters |
|------|------------------|
| `source` | `utm_source`, `ref` |
| `medium` | `utm_medium`, `adGroup`, `adGroupId` |
| `campaign` | `utm_campaign` |
| `term` | `utm_term` |
| `content` | `utm_content` |

Change them in `with_config` through the `tracking_codes` field (a `BTreeMap<String, Vec<String>>`):

```rust
simplestats
    .tracking_codes
    .get_mut("source")
    .unwrap()
    .push("via".to_owned());
```

The referer is no tracking code: it comes from the `Referer` header (or a forwarded `document_referer` query parameter / `X-Document-Referer` header for headless setups).

## Queue

All API calls run as queued jobs, so no request waits for the SimpleStats API, and failed calls are retried. The visitor and a session login are pushed to the queue after the response is sent (graceful shutdown waits for them). Tracking called inside a database transaction waits for its commit and never fails the transaction: errors of the queue push or of your listeners on the `...Tracked` events are reported instead. The visitor of the request is queued right away, so a rollback only drops the event, not its visitor. Keep a queue worker running, like for any other job of your app:

```bash
laravel queue:work
# or
cargo run -- queue:work
```

On the `sync` queue connection the API calls run inside the request and page views stay off.

## Page Views

The crate counts the pages each visitor opens, so you see how deep visitors from each channel, campaign and entry page browse, and which pages are viewed most. Page views are on by default and do not count against your monthly event quota.

Your app runs as one long-lived process, so each server process collects page views in memory and sends them as one batch per minute through your queue (and when the server shuts down). They stay off while your default queue connection is `sync`, because every batch would then be sent inside a page request. To turn page views off, set `SIMPLESTATS_PAGE_VIEWS=false`.

**Pages behind a login: add them to `except`.** Logged-in app usage is no page view, but the middleware cannot see which routes require a login. Add the paths of your logged-in area to `except` (see [Configuration](#configuration)), e.g. `dashboard*`, `settings*`. Paths in `except` are neither tracked as visitors nor counted as page views.

## Status Check

Check your setup with the status command:

```bash
laravel simplestats:status
# or
cargo run -- simplestats:status
```

It shows whether tracking is enabled, the API token is set, which queue is used, which bot detection is active, a reminder about trusted proxies, whether page views are on, and whether the API is reachable with your token (`--skip-api` skips that check). It exits with a non-zero code when something is broken (missing token, API not reachable, token rejected), so it also works as a health check.

## Beacon

Only needed for pages that never reach your app: pages served from a static cache or CDN ("Cache Everything"), a marketing site outside your app (Next.js, Webflow, Framer, ...) or a single page app on another domain that talks to your API.

Enabling the beacon (`SIMPLESTATS_BEACON_ENABLED=true`) registers a tiny GET endpoint that returns a 1x1 pixel, plus a script at the same path with `.js` appended that requests it on every page view. Add it to your layout or to your marketing site:

```html
<script src="https://my-app.com/assets/v.js" defer></script>
```

The route is registered in the first group of `SIMPLESTATS_MIDDLEWARE_GROUPS`, so it always carries the tracking middleware. Beacon requests are only counted from your own domains (`APP_URL` and `SIMPLESTATS_OWN_DOMAINS`). See [Static Caching & CDNs](https://simplestats.io/docs/static-caching) for details.

Pick a path that looks like a regular asset: paths containing "track", "stats", "analytics", "beacon", "collect" or "pixel" are blocked by common ad blocker lists, and a path with a file extension may be cached by your CDN before it ever reaches your app.

## Tracking Storage

A visitor is tracked once per day. Its attribution (UTMs, referer, entry page, visitor properties) is kept for the rest of the day (each value cut to 255 bytes, so a crafted link cannot outgrow the default cookie session), so a registration or payment later in the visit is linked to the channel it came from. By default it lives in the visitor's session. For stateless setups without a session cookie, set `SIMPLESTATS_TRACKING_STORAGE=cache` and `SIMPLESTATS_MIDDLEWARE_GROUPS=api` (or `web,api`). With `session` storage, requests without a session (every request in the `api` group) are not tracked at all, otherwise each of them would count as a new visitor. The cache storage, skip hints and the page view pause use your app's default cache store; use a shared store (database, redis) when web server and queue worker run as separate processes.

## Bot Detection

Bots and crawlers are filtered out before anything is tracked. Headless browsers, HTTP libraries (curl, python-requests, ...), browser prefetch requests and clients faking a real browser are skipped as well, and the SimpleStats API additionally filters datacenter IPs.

By default, the crate uses a small heuristic without any dependency. Bots are: an empty user agent or one longer than 1024 bytes, known bots by name (Googlebot, bingbot, ...), bot, crawler, monitoring and HTTP library tokens as whole words (curl, python-requests, okhttp, ...), and every other user agent that neither starts with `Mozilla/` or `Opera/` nor comes from a native app. Native apps count as visitors: iOS apps (`CFNetwork`) and Android apps (`Dalvik`). An app that sends its own user agent through an HTTP library (okhttp, Alamofire without `CFNetwork`) counts as a bot; send a browser-like user agent or enable the `bot-detection` feature for those.

For the same precision as the PHP client (which uses Matomo's device detector), enable the optional `bot-detection` feature:

```bash
cargo add simplestats-laravel-rust-client --features bot-detection
```

It uses [ua-detector](https://crates.io/crates/ua-detector), a Rust implementation tested against Matomo's device detector fixtures. Note its licence: **ua-detector is LGPL-3.0-or-later**. This crate stays MIT, but your app then links an LGPL library. For server software you do not distribute this has no practical effect, for binaries you distribute to others the LGPL terms apply. That is why the feature is off by default.

The detector is slow to build and run without optimizations, so add this to your app's `Cargo.toml` to keep `cargo run` fast in development (Cargo ignores this setting when it comes from a dependency):

```toml
[profile.dev.package.ua-detector]
opt-level = 3
```

## Differences to the PHP Client

The crate tracks the same data as [laravel-client](https://github.com/simplestats-io/laravel-client), with these differences:

- **Setup in code instead of a config file.** The user and payment models and the visitor resolver are registered on the service provider (`track_users::<User>()`, `track_payments::<Payment>()`, `resolve_visitor_properties(...)`). All other options are environment variables, including the lists (`SIMPLESTATS_EXCEPT`, `SIMPLESTATS_OWN_DOMAINS`, `SIMPLESTATS_BLOCKED_IPS`, `SIMPLESTATS_MIDDLEWARE_GROUPS`, `SIMPLESTATS_TRACKING_STORAGE`).
- **Traits instead of contracts.** There are no separate `...WithCondition` contracts: conditions are the `passes_tracking_condition` and `tracking_condition_changed` methods. User properties come from `TrackablePerson::tracking_properties`.
- **No payment provider adapters.** There is no Cashier for Laravel Rust, so payments always go through `TrackablePayment`. A payment whose `tracking_person` fails is tracked without attribution instead of failing the save.
- **Logins.** Laravel Rust has no login event: session logins are detected by a middleware in the `web` group, token logins need `simplestats::track_login(&user)`.
- **Sessionless requests.** With the `session` tracking storage, requests without a session (the `api` group) are not tracked. The PHP client counts each of them as a new visitor; use the `cache` storage for API-only setups.
- **Transactions.** Tracking inside a database transaction waits for the commit and never makes the transaction fail; a failing queue push or event listener is reported. The visitor of the request is queued right away, outside the transaction.
- **Pages behind a login are counted as page views** unless you add them to `except`.
- **Page views** are collected by each server process and sent once a minute, no queue worker buffer is involved. Only the `sync` driver turns them off. With several server processes, a visitor may get a few more views than the daily cap.
- **Bot detection** is a heuristic by default, the Matomo-grade detector is the optional `bot-detection` feature (see above). User agents longer than 1024 bytes always count as bots.
- **Days and times are UTC.** A visitor's day starts at midnight UTC.
- **Proxies.** `X-Forwarded-For` only counts through the trusted proxies of Laravel Rust (see [Trust your reverse proxy](#trust-your-reverse-proxy)), the PHP client reads it from any request. `CF-Connecting-IP`, `True-Client-IP` and `X-Real-IP` work as in PHP.
- **Blocked IP ranges** also work for IPv6.
- **The status command** has no payments and no queue worker line.

## Privacy

The crate runs on your server, not in your visitors' browser. It sets no cookies of its own (the `session` tracking storage uses the session your app already has), and IP addresses and user agents are only used to detect country and device, never stored. Visitors are counted with an anonymous hash of IP, user agent and your `APP_KEY` that changes every day. SimpleStats is GDPR compliant and hosted in the EU, see our [compliance page](https://simplestats.io/compliance).

## Documentation

- [Laravel Rust analytics with SimpleStats](https://simplestats.io/laravel-rust-analytics)
- [SimpleStats documentation](https://simplestats.io/docs)
- [API reference on docs.rs](https://docs.rs/simplestats-laravel-rust-client)

## Testing

```bash
cargo test
cargo test --features bot-detection
```

## Changelog

Please see [CHANGELOG](CHANGELOG.md) for more information on what has changed recently.

## Security Vulnerabilities

Please review [our security policy](https://github.com/simplestats-io/laravel-rust-client/security/policy) on how to report security vulnerabilities.

## Credits

- [Zacharias Creutznacher](https://github.com/sairahcaz)
- [All Contributors](https://github.com/simplestats-io/laravel-rust-client/graphs/contributors)

## License

The MIT License (MIT). Please see [License File](LICENSE) for more information.
