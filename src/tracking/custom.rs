//! Custom events and custom properties.

use serde_json::{Map, Value};

use super::events::{CustomEventTracked, CustomPropertiesTracked};
use super::{Person, format_time, now, send};
use crate::api::Endpoint;
use crate::visit;

/// Tracks a custom event of a user or visitor (laravel-client `trackCustomEvent`), such as
/// `track_custom_event(order.id.to_string(), "order_shipped", &user)`. `id` makes the event
/// unique, so a retry never counts it twice.
///
/// Events of a visitor the middleware never tracked are skipped: the API could never attribute
/// them.
pub async fn track_custom_event(id: impl Into<String>, name: impl Into<String>, person: impl Into<Person>) {
    let person = person.into();

    if !person.is_known().await {
        return;
    }

    let mut payload = Map::new();
    payload.insert("id".to_owned(), Value::from(id.into()));
    payload.insert("name".to_owned(), Value::from(name.into()));
    payload.insert("time".to_owned(), Value::from(format_time(now())));
    person.attribute(&mut payload);

    let payload = Value::Object(payload);

    send(Endpoint::CustomEvent, payload.clone(), CustomEventTracked { payload }).await;
}

/// Tracks custom properties of a user or visitor (laravel-client `trackCustomProperties`), such
/// as `track_custom_properties([("plan", "pro")], &user)`. Each name keeps one current value per
/// person. Values should be scalars.
///
/// Properties of a visitor are also kept with its attribution, so a registration later in the
/// visit inherits them. Properties of a visitor the middleware never tracked are skipped.
pub async fn track_custom_properties<K, V>(properties: impl IntoIterator<Item = (K, V)>, person: impl Into<Person>)
where
    K: Into<String>,
    V: Into<Value>,
{
    let person = person.into();

    if !person.is_known().await {
        return;
    }

    let properties = crate::limits::cap_properties(
        properties
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect(),
    );

    // The API requires at least one property.
    if properties.is_empty() {
        return;
    }

    if let Person::Visitor(hash) = &person {
        visit::store_properties(hash, properties.clone()).await;
    }

    let mut payload = Map::new();
    payload.insert("properties".to_owned(), Value::Object(properties));
    payload.insert("time".to_owned(), Value::from(format_time(now())));
    person.attribute(&mut payload);

    let payload = Value::Object(payload);

    send(
        Endpoint::CustomProperties,
        payload.clone(),
        CustomPropertiesTracked { payload },
    )
    .await;
}
