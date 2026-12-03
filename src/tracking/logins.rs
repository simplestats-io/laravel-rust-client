//! Login tracking. Laravel Rust has no login event: the visitor middleware detects session
//! logins and calls [`track_session_login`]; token and API logins call [`track_login`].

use laravel::db::{self, col};
use serde_json::Value;

use super::events::LoginTracked;
use super::{BoxFuture, Registry, TrackablePerson, catch_panic, format_time, has_usable_key, now, send};
use crate::api::Endpoint;
use crate::visit;

/// Tracks a login of `user` (laravel-client `trackLogin`), with the IP and user agent of the
/// visitor of the current request. Call it for logins the middleware can't see, such as an API
/// token login; session logins are tracked automatically.
pub async fn track_login<P: TrackablePerson>(user: &P) {
    let id = user.tracking_key();

    if !has_usable_key::<P>(&id) {
        return;
    }

    let tracking_data = match visit::current_visitor_hash() {
        Some(hash) => visit::tracking_data(&hash).await.unwrap_or_default(),
        None => visit::TrackingData::default(),
    };

    let payload = serde_json::json!({
        "stats_user_id": id,
        "stats_user_time": format_time(user.tracking_time()),
        "ip": tracking_data.ip,
        "user_agent": tracking_data.user_agent,
        "time": format_time(now()),
    });

    send(Endpoint::Login, payload.clone(), LoginTracked { payload }).await;
}

/// Tracks the login of the session user with this id, when the application registered its user
/// type with `track_users::<U>()`. Called by the middleware after a login in the request.
pub async fn track_session_login(user_id: &str) {
    if let Some(track) = Registry::current().await.and_then(|registry| registry.session_login) {
        track(user_id.to_owned()).await;
    }
}

pub(crate) fn session_login<U: TrackablePerson>(user_id: String) -> BoxFuture<()> {
    Box::pin(async move {
        catch_panic(async {
            match find::<U>(&user_id).await {
                Ok(Some(user)) if user.passes_tracking_condition() => track_login(&user).await,
                Ok(_) => {}
                Err(error) => laravel::report(error),
            }
        })
        .await;
    })
}

/// Finds a `U` by the id the session guard stored. The query builder is used instead of the
/// model's own `find`, which only exists on the concrete type.
async fn find<U: TrackablePerson>(id: &str) -> laravel::Result<Option<U>> {
    // The guard stores the key as JSON: `1` for integer keys, `"0193..."` for UUIDs.
    let key: U::Key = match serde_json::from_str(id) {
        Ok(key) => key,
        Err(_) => serde_json::from_value(Value::String(id.to_owned()))?,
    };

    let mut query = db::table(U::META.table).filter(col(U::META.key.name()).eq(key));

    if let Some(connection) = U::META.connection {
        query = query.connection(connection);
    }

    query.first::<U>().await
}
