//! The tracked visitor of the current request and its stored attribution, shared with the
//! registration, login and page view tracking.
//!
//! The attribution is kept for the day in the session or in the cache (`tracking_storage`). The
//! session of the current request is only reachable while the visitor middleware runs, so with
//! session storage the functions below only find data inside a request (a queued job has none).

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use laravel::session::Session;
use laravel::time::{ToSpan, ZonedDateTime};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::{Config, TrackingStorage};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrackingData {
    pub ip: Option<String>,
    /// PHP-`urlencode`d, the wire format of every client: the backend decodes it.
    pub user_agent: Option<String>,
    pub referer: Option<String>,
    pub source: Option<String>,
    pub medium: Option<String>,
    pub campaign: Option<String>,
    pub term: Option<String>,
    pub content: Option<String>,
    pub page: Option<String>,
    pub properties: Option<Map<String, Value>>,
}

#[derive(Clone)]
struct Current {
    visitor_hash: String,
    session: Option<Session>,
    pending_visitor: Arc<Mutex<Option<Value>>>,
    pending_login: Arc<Mutex<Option<String>>>,
}

tokio::task_local! {
    static CURRENT: Current;
}

/// Visitor hash of the current request (set by the middleware), None outside a tracked request.
pub fn current_visitor_hash() -> Option<String> {
    CURRENT.try_with(|current| current.visitor_hash.clone()).ok()
}

/// Stored attribution for a visitor hash, None when that visitor was never tracked.
pub async fn tracking_data(visitor_hash: &str) -> Option<TrackingData> {
    Storage::current()
        .get(visitor_hash)
        .await
        .filter(|stored| !stored.skipped)
        .map(|stored| stored.data)
}

/// Whether this visitor hash was tracked (laravel-client `SimplestatsClient::isTrackedVisitor`).
pub async fn is_tracked(visitor_hash: &str) -> bool {
    Storage::current().has(visitor_hash).await
}

/// Merges custom properties into the stored visitor data (inherited on sign-up). Does nothing
/// for a visitor that was never tracked: storing data for it would stop it from being tracked.
pub async fn store_properties(visitor_hash: &str, properties: Map<String, Value>) {
    let storage = Storage::current();

    let Some(mut stored) = storage.get(visitor_hash).await else {
        return;
    };

    let known = stored.data.properties.take().unwrap_or_default();
    stored.data.properties = Some(crate::limits::merge_properties(properties, known));

    storage.put(visitor_hash, &stored).await;
}

/// Runs `future` (the rest of the request) with the visitor hash and session visible to
/// [`current_visitor_hash`] and the storage functions, and the request's not yet queued visitor
/// payload available to [`take_pending_visitor`].
pub(crate) async fn scope<F: Future>(
    visitor_hash: String,
    session: Option<Session>,
    pending_visitor: Option<Value>,
    future: F,
) -> F::Output {
    let current = Current {
        visitor_hash,
        session,
        pending_visitor: Arc::new(Mutex::new(pending_visitor)),
        pending_login: Arc::new(Mutex::new(None)),
    };

    CURRENT.scope(current, future).await
}

/// Takes the visitor payload of the current request if it was not queued yet, so whoever queues
/// first (the middleware after the response, or an event tracked during the request) queues it.
pub(crate) fn take_pending_visitor() -> Option<Value> {
    CURRENT
        .try_with(|current| {
            current
                .pending_visitor
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        })
        .ok()
        .flatten()
}

/// Hands a session login detected during the request to the visitor middleware, which sends it
/// after the request's visitor. False outside the middleware's scope.
pub(crate) fn hand_over_login(user_id: &str) -> bool {
    CURRENT
        .try_with(|current| {
            *current.pending_login.lock().unwrap_or_else(PoisonError::into_inner) = Some(user_id.to_owned());
        })
        .is_ok()
}

pub(crate) fn take_pending_login() -> Option<String> {
    CURRENT
        .try_with(|current| {
            current
                .pending_login
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        })
        .ok()
        .flatten()
}

/// The API's time format, `Y-m-d H:i:s P` in UTC.
pub(crate) fn format_time(time: &ZonedDateTime) -> String {
    time.with_time_zone(laravel::time::tz::TimeZone::UTC)
        .strftime("%Y-%m-%d %H:%M:%S %:z")
        .to_string()
}

/// What the storage holds per visitor: the attribution plus the hash and day the visitor event
/// was sent with (page views and, in session mode, later events must reference that hash).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Stored {
    #[serde(flatten)]
    pub data: TrackingData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_day: Option<String>,
    /// A visitor with a referer the API flagged: handled for the day, but never sent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
}

impl Stored {
    pub(crate) fn skipped() -> Self {
        Self {
            skipped: true,
            ..Self::default()
        }
    }

    /// The hash of the visitor event, only on the day it was sent.
    pub(crate) fn anchor_on(&self, day: &str) -> Option<&str> {
        self.anchor_hash
            .as_deref()
            .filter(|_| self.anchor_day.as_deref() == Some(day))
    }
}

pub(crate) const SESSION_KEY: &str = "simplestats.tracking";
pub(crate) const CACHE_KEY_PREFIX: &str = "simplestats:tracking:";

/// laravel-client's `TrackingStorage`: one entry per session, or one cache entry per daily
/// visitor hash until the end of the day. Errors of the store are reported and read as "nothing
/// stored", tracking must never break the host app.
pub(crate) enum Storage {
    Session(Option<Session>),
    Cache,
}

impl Storage {
    pub(crate) fn new(kind: TrackingStorage, session: Option<Session>) -> Self {
        match kind {
            TrackingStorage::Session => Self::Session(session),
            TrackingStorage::Cache => Self::Cache,
        }
    }

    fn current() -> Self {
        let app_config = laravel::config();
        let kind = app_config.section::<Config>().tracking_storage;
        let session = CURRENT.try_with(|current| current.session.clone()).ok().flatten();

        Self::new(kind, session)
    }

    pub(crate) const fn is_cache(&self) -> bool {
        matches!(self, Self::Cache)
    }

    /// Session storage on a request without a session (the `api` group): nothing could remember
    /// the visitor, so every request would count as a new one.
    pub(crate) const fn lacks_session(&self) -> bool {
        matches!(self, Self::Session(None))
    }

    pub(crate) async fn get(&self, visitor_hash: &str) -> Option<Stored> {
        match self {
            Self::Session(session) => session.as_ref()?.get(SESSION_KEY),
            Self::Cache => {
                if visitor_hash.is_empty() {
                    return None;
                }

                laravel::cache::get(&cache_key(visitor_hash))
                    .await
                    .unwrap_or_else(|error| {
                        laravel::report(error);
                        None
                    })
            }
        }
    }

    pub(crate) async fn has(&self, visitor_hash: &str) -> bool {
        match self {
            Self::Session(session) => session
                .as_ref()
                .and_then(|session| session.get::<Value>(SESSION_KEY))
                .is_some_and(|value| !is_empty(&value)),
            Self::Cache => laravel::cache::has(&cache_key(visitor_hash))
                .await
                .unwrap_or_else(|error| {
                    laravel::report(error);
                    false
                }),
        }
    }

    pub(crate) async fn put(&self, visitor_hash: &str, stored: &Stored) {
        match self {
            Self::Session(session) => {
                if let Some(session) = session {
                    session.put(SESSION_KEY, stored);
                }
            }
            Self::Cache => {
                if let Err(error) =
                    laravel::cache::put(&cache_key(visitor_hash), stored, seconds_until_midnight().seconds()).await
                {
                    laravel::report(error);
                }
            }
        }
    }

    pub(crate) async fn forget(&self, visitor_hash: &str) {
        match self {
            Self::Session(session) => {
                if let Some(session) = session {
                    session.forget(SESSION_KEY);
                }
            }
            Self::Cache => {
                if let Err(error) = laravel::cache::forget(&cache_key(visitor_hash)).await {
                    laravel::report(error);
                }
            }
        }
    }
}

fn cache_key(visitor_hash: &str) -> String {
    format!("{CACHE_KEY_PREFIX}{visitor_hash}")
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.is_empty(),
        Value::Array(list) => list.is_empty(),
        Value::String(text) => text.is_empty(),
        _ => false,
    }
}

// The visitor hash changes at midnight (UTC, the framework's clock), so its entry may go then.
fn seconds_until_midnight() -> i64 {
    let now = laravel::now();
    let elapsed = i64::from(now.hour()) * 3600 + i64::from(now.minute()) * 60 + i64::from(now.second());

    (86_400 - elapsed).max(1)
}
