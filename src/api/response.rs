//! What a successful API response tells the client, for example skip hints (`skip`) in the
//! answer to `stats-visitor`. Called by [`SendApiRequest`](crate::jobs::SendApiRequest) after a
//! 2xx response.

use serde_json::Value;

use super::Endpoint;

/// Handles the body of a successful response per endpoint: the `skip` hints of `stats-visitor`
/// are remembered for the visitor middleware. Must never fail, the API already accepted the
/// request.
pub(crate) async fn succeeded(endpoint: Endpoint, body: &Value) {
    if endpoint == Endpoint::Visitor {
        crate::middleware::skip_rules::remember(body.get("skip")).await;
    }
}
