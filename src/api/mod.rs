//! The SimpleStats ingest API: the endpoints, the HTTP client and the queued request job.
//!
//! Tracking code never calls the API inline. It calls [`dispatch`], which queues a
//! [`crate::jobs::SendApiRequest`], so an outage of the API never slows down or
//! breaks a request of the host app.

mod response;

use std::fmt;

use laravel::http::client::{self, PendingRequest};
use laravel::time::ToSpan;
use serde_json::Value;

use crate::config::Config;
use crate::jobs::SendApiRequest;

pub(crate) use response::succeeded;

/// Sent as `X-SimpleStats-Client-Version` with every request.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The ingest endpoints, relative to `api_url`. The values are stored in queued jobs, so they
/// must not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Endpoint {
    #[serde(rename = "stats-visitor")]
    Visitor,
    #[serde(rename = "stats-user")]
    User,
    #[serde(rename = "stats-login")]
    Login,
    #[serde(rename = "stats-payment")]
    Payment,
    #[serde(rename = "stats-custom-event")]
    CustomEvent,
    #[serde(rename = "stats-custom-properties")]
    CustomProperties,
    #[serde(rename = "stats-views")]
    Views,
}

impl Endpoint {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Visitor => "stats-visitor",
            Self::User => "stats-user",
            Self::Login => "stats-login",
            Self::Payment => "stats-payment",
            Self::CustomEvent => "stats-custom-event",
            Self::CustomProperties => "stats-custom-properties",
            Self::Views => "stats-views",
        }
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.path())
    }
}

/// The base request every API call starts from: `api_url`, bearer token, JSON, 5 second timeout.
pub fn request(config: &Config) -> PendingRequest {
    client::base_url(&config.api_url)
        .token(config.api_token().unwrap_or_default())
        .header("X-SimpleStats-Client-Version", VERSION)
        .accept_json()
        .timeout(5.seconds())
}

/// Queues `payload` for `endpoint` on the configured queue. Never fails: tracking must not break
/// the host app, so a failed push is reported and the event dropped. Does nothing while tracking
/// is disabled or no API token is set.
///
/// Inside a database transaction the push waits for the commit. It runs as our own after-commit
/// work that reports its errors, so a failing push never turns the application's committed
/// transaction into an `AfterCommitError`.
pub async fn dispatch(endpoint: Endpoint, payload: Value) {
    let queue = {
        let app_config = laravel::config();
        let config = app_config.section::<Config>();

        if !config.enabled || config.api_token().is_none() {
            return;
        }

        config.queue.clone()
    };

    let push = move || async move {
        let job = SendApiRequest { endpoint, payload };

        if let Err(error) = job.dispatch().on_queue(&queue).await {
            laravel::report(error);
        }

        Ok(())
    };

    if let Err(error) = laravel::db::after_commit(push).await {
        laravel::report(error);
    }
}
