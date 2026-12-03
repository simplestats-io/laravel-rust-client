//! Custom properties resolved when a visitor is tracked. User properties come from
//! [`TrackablePerson::tracking_properties`](super::TrackablePerson::tracking_properties).

use std::future::Future;
use std::sync::Arc;

use laravel::http::HeaderMap;
use serde_json::{Map, Value};

use super::{Registry, VisitorResolver, catch_panic};

/// Resolves custom properties for a visitor at the moment it is first tracked, such as an A/B
/// test variant from a cookie. They are sent with the visitor and inherited by a registration
/// later in the same visit. Register it with
/// `SimplestatsServiceProvider::new().resolve_visitor_properties(AbTestVariant)`.
///
/// ```ignore
/// struct AbTestVariant;
///
/// impl simplestats::ResolvesVisitorCustomProperties for AbTestVariant {
///     async fn resolve(&self, headers: &HeaderMap) -> laravel::Result<Map<String, Value>> {
///         let variant = if headers.contains_key("x-beta") { "B" } else { "A" };
///         Ok(Map::from_iter([("ab_test".to_owned(), Value::from(variant))]))
///     }
/// }
/// ```
///
/// An error is reported and the visitor is tracked without properties.
pub trait ResolvesVisitorCustomProperties: Send + Sync + 'static {
    fn resolve(&self, headers: &HeaderMap) -> impl Future<Output = laravel::Result<Map<String, Value>>> + Send;
}

pub(crate) fn boxed<R: ResolvesVisitorCustomProperties>(resolver: R) -> VisitorResolver {
    let resolver = Arc::new(resolver);

    Arc::new(move |headers| {
        let resolver = Arc::clone(&resolver);
        Box::pin(async move { resolver.resolve(&headers).await })
    })
}

/// The registered visitor resolver's properties for a request with these headers, empty without
/// a resolver or when it fails.
pub async fn resolve_visitor_properties(request_headers: &HeaderMap) -> Map<String, Value> {
    let Some(resolve) = Registry::current()
        .await
        .and_then(|registry| registry.visitor_properties.clone())
    else {
        return Map::new();
    };

    match catch_panic(resolve(request_headers.clone())).await {
        Some(Ok(properties)) => properties,
        Some(Err(error)) => {
            laravel::report(error);
            Map::new()
        }
        None => Map::new(),
    }
}
