//! Tracking of registrations, logins, payments, custom events and custom properties.
//!
//! Registrations and payments are tracked by listeners on the model events of the types the
//! application registers with [`SimplestatsServiceProvider`](crate::SimplestatsServiceProvider)
//! (`track_users::<User>()`, `track_payments::<Payment>()`). Session logins are detected by the
//! [`remember_session_user`] middleware. Everything else is a plain function: [`track_login`],
//! [`track_custom_event`] and [`track_custom_properties`].

pub mod custom;
pub mod events;
pub mod logins;
pub mod payments;
mod person;
pub mod properties;
pub mod users;

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use laravel::container::{Inject, Registrar};
use laravel::db::Value as DbValue;
use laravel::http::{HeaderMap, Next, Request, Response, middleware};
use laravel::model::Model;
use laravel::session::Session;
use laravel::time::{Timestamp, tz::TimeZone};
use serde_json::{Map, Value};

use crate::api::{self, Endpoint};
use crate::config::Config;

pub use custom::{track_custom_event, track_custom_properties};
pub use logins::track_login;
pub use payments::{TrackablePayment, TrackingSubscription};
pub use person::{Person, Visitor};
pub use properties::ResolvesVisitorCustomProperties;
pub use users::TrackablePerson;

/// The payload's time format, validated literally by the API (`date_format:Y-m-d H:i:s P`).
const TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S %:z";

/// Context key of the session user's id at the start of the request, see [`remember_session_user`].
const SESSION_USER_KEY: &str = "simplestats.session_user";

/// The session guard's key for the logged-in user's id (`USER_ID_KEY` of laravel-rust-http, not
/// exported through `laravel`).
const SESSION_USER_ID: &str = "_auth.web.id";

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub(crate) type VisitorResolver =
    Arc<dyn Fn(HeaderMap) -> BoxFuture<laravel::Result<Map<String, Value>>> + Send + Sync>;

/// What the application registered through the provider's builder methods. Bound as a container
/// instance, so the untyped entry points (session logins, visitor properties) reach the
/// application's types.
#[derive(Clone, Default)]
pub(crate) struct Registry {
    pub(crate) session_login: Option<fn(String) -> BoxFuture<()>>,
    pub(crate) visitor_properties: Option<VisitorResolver>,
}

impl Registry {
    pub(crate) async fn current() -> Option<Inject<Self>> {
        laravel::resolve::<Self>().await.ok()
    }
}

pub(crate) fn register(app: &mut Registrar, registry: &Registry) {
    app.instance(registry.clone());
    app.middleware().web(|web| {
        web.append(remember_session_user);
    });
}

/// Appended to the `web` group whatever `middleware_groups` says, so session logins are seen
/// wherever the session lives.
///
/// Remembers who was logged in when the request started, so a registration whose tracking
/// condition passes in the user's own session can count the login that was skipped while it did
/// not pass yet (laravel-client asks `auth()->user()` there, listeners here have no request).
///
/// Detects logins: the framework has no login event, so a user that is in the session after the
/// request but was not before logged in during it. Inside the visitor middleware the login is
/// handed to it, which sends it after the request's visitor; otherwise it is tracked here.
#[middleware]
pub async fn remember_session_user(request: Request, next: Next) -> Response {
    let session = request.session().ok().cloned();
    let before = session_user_id(session.as_ref());

    if let Some(id) = &before {
        laravel::context::add_hidden(SESSION_USER_KEY, id.clone());
    }

    let response = next.run(request).await;

    if let Some(user_id) = logged_in_user(before, session.as_ref())
        && !crate::visit::hand_over_login(&user_id)
    {
        after_response(async move { logins::track_session_login(&user_id).await }).await;
    }

    response
}

fn session_user_id(session: Option<&Session>) -> Option<Value> {
    session?.get::<Value>(SESSION_USER_ID).filter(|id| !id.is_null())
}

/// The id of a user that logged in during the request: string ids as they are, numbers as their
/// JSON text.
fn logged_in_user(before: Option<Value>, session: Option<&Session>) -> Option<String> {
    let after = session_user_id(session).filter(|after| Some(after) != before.as_ref())?;

    Some(match after {
        Value::String(id) => id,
        other => other.to_string(),
    })
}

/// Runs tracking work that the response does not depend on (queue pushes, the login's user
/// lookup) after the response, like laravel-client's deferred callbacks. Only the server defers:
/// graceful shutdown waits for that work. Elsewhere (tests, commands) and when the server is
/// already shutting down, the work runs right away.
pub(crate) async fn after_response<F>(work: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let slot = Arc::new(Mutex::new(Some(Box::pin(work))));

    if laravel::foundation::host().is_some_and(|host| host.is_server()) {
        let deferred = Arc::clone(&slot);
        let background = laravel::task::background(async move {
            let work = deferred.lock().unwrap_or_else(PoisonError::into_inner).take();

            if let Some(work) = work {
                work.await;
            }

            Ok(())
        });

        if background.is_ok() {
            return;
        }
    }

    let work = slot.lock().unwrap_or_else(PoisonError::into_inner).take();

    if let Some(work) = work {
        work.await;
    }
}

pub(crate) fn session_user() -> Option<Value> {
    laravel::context::get_hidden(SESSION_USER_KEY)
}

/// Formats a time as the API expects it: UTC in `Y-m-d H:i:s P`, e.g. `2026-12-01 19:30:00 +00:00`.
pub fn format_time(time: Timestamp) -> String {
    time.to_zoned_datetime(TimeZone::UTC).strftime(TIME_FORMAT).to_string()
}

pub(crate) fn enabled() -> bool {
    laravel::config().section::<Config>().enabled
}

pub(crate) fn now() -> Timestamp {
    laravel::now().timestamp()
}

/// The model's key as JSON: a number for integer keys, a string for UUID, ULID and text keys.
pub fn model_key<M: Model>(model: &M) -> Value {
    column(model, M::META.key.name()).unwrap_or(Value::Null)
}

/// The model's `created_at`, when the model has a timestamp column for it.
pub fn model_created_at<M: Model>(model: &M) -> Option<Timestamp> {
    let name = M::META.created_at.as_ref()?.name;
    let field = M::META.columns.iter().find(|field| field.name == name)?;

    match (field.value)(model) {
        DbValue::Timestamp(time) => time,
        DbValue::DateTime(time) => time
            .and_then(|time| time.to_zoned_datetime(TimeZone::UTC).ok())
            .map(|time| time.timestamp()),
        _ => None,
    }
}

fn column<M: Model>(model: &M, name: &str) -> Option<Value> {
    let field = M::META.columns.iter().find(|field| field.name == name)?;

    Some(match (field.value)(model) {
        DbValue::SmallInteger(value) => value.map(Value::from)?,
        DbValue::Integer(value) => value.map(Value::from)?,
        DbValue::BigInteger(value) => value.map(Value::from)?,
        DbValue::UnsignedInteger(value) => value.map(Value::from)?,
        DbValue::Text(value) => value.map(|value| Value::from(value.into_owned()))?,
        DbValue::Uuid(value) => value.map(|value| Value::from(value.to_string()))?,
        DbValue::Ulid(value) => value.map(|value| Value::from(value.to_string()))?,
        _ => return None,
    })
}

/// A whole amount as an integer (`1999`), anything else as a float.
pub(crate) fn amount(value: f64) -> Value {
    #[allow(clippy::cast_possible_truncation)]
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// Dispatches the application event, then queues the API request. Errors of the application's
/// listeners are reported, never returned: tracking must not break the code that tracks.
///
/// A visitor of the current request that is still pending is queued first, so the backend always
/// knows the visitor before the events that reference it.
pub(crate) async fn send<E: Send + Sync + 'static>(endpoint: Endpoint, payload: Value, event: E) {
    if !enabled() {
        return;
    }

    flush_pending_visitor().await;
    queue(endpoint, payload, event).await;
}

/// Queues the current request's visitor (and dispatches `VisitorTracked`) unless that happened
/// already.
pub(crate) async fn flush_pending_visitor() {
    if !enabled() {
        return;
    }

    if let Some(payload) = crate::visit::take_pending_visitor() {
        let event = events::VisitorTracked {
            payload: payload.clone(),
        };
        queue(Endpoint::Visitor, payload, event).await;
    }
}

/// Inside a database transaction the event and the push wait for the commit. They run as our own
/// after-commit work that reports its errors, so a failing listener of the application or a
/// failing push never turns its committed transaction into an `AfterCommitError`.
async fn queue<E: Send + Sync + 'static>(endpoint: Endpoint, payload: Value, event: E) {
    let work = move || async move {
        if let Err(error) = laravel::event::dispatch(event).await {
            laravel::report(error);
        }

        api::dispatch(endpoint, payload).await;

        Ok(())
    };

    if let Err(error) = laravel::db::after_commit(work).await {
        laravel::report(error);
    }
}
