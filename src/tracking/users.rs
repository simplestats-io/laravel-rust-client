//! Registration tracking for the application's user model.

use std::future::Future;

use laravel::container::Registrar;
use laravel::event::Event;
use laravel::model::{Changes, Created, Model, Updated};
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use super::events::UserTracked;
use super::{catch_panic, format_time, has_usable_key, model_created_at, model_key, now, send, session_user};
use crate::api::Endpoint;
use crate::visit;

/// The application's user model. Register it with
/// `SimplestatsServiceProvider::new().track_users::<User>()`; every created user is then tracked
/// as a registration, and session logins are tracked for it.
///
/// Every method has a default, so `impl simplestats::TrackablePerson for User {}` is enough. To
/// track a user only once a condition holds, such as a verified email, override
/// [`passes_tracking_condition`](Self::passes_tracking_condition) and
/// [`tracking_condition_changed`](Self::tracking_condition_changed):
///
/// ```ignore
/// impl simplestats::TrackablePerson for User {
///     fn passes_tracking_condition(&self) -> bool {
///         self.email_verified_at.is_some()
///     }
///
///     fn tracking_condition_changed(&self, changes: &Changes<Self>) -> bool {
///         changes.has(User::email_verified_at)
///     }
/// }
/// ```
pub trait TrackablePerson: Model {
    /// The id SimpleStats knows the user by. Defaults to the model's key.
    fn tracking_key(&self) -> Value {
        model_key(self)
    }

    /// When the user registered. Defaults to `created_at`, or now for a model without one.
    fn tracking_time(&self) -> Timestamp {
        model_created_at(self).unwrap_or_else(now)
    }

    /// Whether the user may be tracked yet. A user created while this is `false` is tracked by
    /// the update that makes it `true`, and its logins are skipped until then.
    fn passes_tracking_condition(&self) -> bool {
        true
    }

    /// Whether an update changed a column the condition depends on. Only such updates track a
    /// user whose condition passes, so other updates never track it twice.
    fn tracking_condition_changed(&self, changes: &Changes<Self>) -> bool {
        let _ = changes;
        false
    }

    /// Custom properties of the user, sent with its registration, such as
    /// `{"plan": "pro"}`. Values should be scalars. An error is reported and the registration
    /// is tracked without them. They win over properties the visitor had on name conflicts.
    fn tracking_properties(&self) -> impl Future<Output = laravel::Result<Map<String, Value>>> + Send {
        async { Ok(Map::new()) }
    }
}

pub(crate) fn register<U: TrackablePerson>(app: &mut Registrar) {
    app.events().listen(user_created::<U>);
    app.events().listen(user_updated::<U>);
}

// Listener errors and panics fail the `create!` of the host app, so these never return or
// unwind with one...
async fn user_created<U: TrackablePerson>(event: Event<Created<U>>) {
    catch_panic(async {
        if event.model.passes_tracking_condition() {
            track_user(&event.model, false).await;
        }
    })
    .await;
}

async fn user_updated<U: TrackablePerson>(event: Event<Updated<U>>) {
    let user = &event.model;

    catch_panic(async {
        if user.tracking_condition_changed(&event.changes) && user.passes_tracking_condition() {
            // The condition passed within the user's own session (e.g. the verification link
            // opened while logged in): its login was skipped while the condition failed, so count
            // one now. When it passed before the login (an SSO user created verified), the login
            // itself is tracked, so adding one here would count it twice.
            let add_login = session_user().is_some_and(|id| id == model_key(user));

            track_user(user, add_login).await;
        }
    })
    .await;
}

/// Tracks the registration of `user` (laravel-client `trackUser`), attributed to the visitor of
/// the current request.
pub async fn track_user<U: TrackablePerson>(user: &U, add_login: bool) {
    let id = user.tracking_key();

    if !has_usable_key::<U>(&id) {
        return;
    }

    let visitor_hash = visit::current_visitor_hash();
    let tracking_data = match &visitor_hash {
        Some(hash) => visit::tracking_data(hash).await.unwrap_or_default(),
        None => visit::TrackingData::default(),
    };

    let own = user.tracking_properties().await.unwrap_or_else(|error| {
        laravel::report(error);
        Map::new()
    });
    let properties = crate::limits::merge_properties(own, tracking_data.properties.unwrap_or_default());

    let payload = serde_json::json!({
        "id": id,
        "ip": tracking_data.ip,
        "user_agent": tracking_data.user_agent,
        "track_referer": tracking_data.referer,
        "track_source": tracking_data.source,
        "track_medium": tracking_data.medium,
        "track_campaign": tracking_data.campaign,
        "track_term": tracking_data.term,
        "track_content": tracking_data.content,
        "page_entry": tracking_data.page,
        "add_login": add_login,
        "visitor_hash": visitor_hash,
        "time": format_time(user.tracking_time()),
        "properties": properties,
    });

    send(Endpoint::User, payload.clone(), UserTracked { payload }).await;
}
