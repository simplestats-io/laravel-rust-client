use laravel::config::Section;
use laravel::http::client;
use laravel::queue::{Attempt, Queueable, job};
use laravel::time::{ToSpan, ZonedDateTimeArithmetic};
use serde_json::Value;

use crate::api::{self, Endpoint};
use crate::config::Config;

/// Retries up to 15 times: frequently at first (5s, 10s, 60s, ...), then once per day, which
/// gives roughly one week to resolve a major outage. Must match `tries` on `#[job]`.
const TRIES: u32 = 15;

/// Seconds to wait before the next attempt, by attempt number (1-based); the last one repeats.
const BACKOFF: [i64; 7] = [5, 10, 60, 600, 3600, 12 * 3600, 24 * 3600];

/// One API call, as laravel-client's `SendApiRequest`.
#[derive(Debug, Queueable)]
pub struct SendApiRequest {
    pub endpoint: Endpoint,
    pub payload: Value,
}

#[job(name = "simplestats.send_api_request", tries = 15)]
impl SendApiRequest {
    async fn handle(self, config: Section<Config>, attempt: &Attempt) {
        let response = api::request(&config)
            .post(self.endpoint.path())
            .json(&self.payload)
            .await;

        let response = match response {
            Ok(response) if response.successful() => {
                if let Ok(body) = response.json::<Value>() {
                    api::succeeded(self.endpoint, &body).await;
                }
                return;
            }
            Ok(response) => Some(response),
            Err(_) => None,
        };
        let status = response.as_ref().map(|response| response.status().as_u16());

        // A 4xx means the API rejected the request itself (quota reached, invalid token, invalid
        // payload), so retrying can't help and would pile requests up until they drain with a
        // stale timestamp. 429 is temporary and stays on the backoff path...
        if status.is_some_and(|status| (400..500).contains(&status) && status != 429) {
            log_rejection(self.endpoint, status);
            attempt.delete();
            return;
        }

        if attempt.number() >= TRIES {
            log_final_failure(self.endpoint, status);
            attempt.delete();
            return;
        }

        if let Some(response) = &response
            && config.log_errors
        {
            log_error(self.endpoint, response, attempt.number());
        }

        attempt.release(backoff(attempt.number()));
    }
}

fn backoff(attempt: u32) -> ZonedDateTimeArithmetic {
    let index = (attempt.saturating_sub(1) as usize).min(BACKOFF.len() - 1);

    BACKOFF[index].seconds().into()
}

fn log_final_failure(endpoint: Endpoint, status: Option<u16>) {
    tracing::warn!(route = %endpoint, status, "SimpleStats API request failed after all retries.");
}

fn log_rejection(endpoint: Endpoint, status: Option<u16>) {
    tracing::warn!(route = %endpoint, status, "SimpleStats API rejected the request, it is not retried.");
}

fn log_error(endpoint: Endpoint, response: &client::Response, attempt: u32) {
    tracing::error!(
        route = %endpoint,
        status = response.status().as_u16(),
        body = %response.text(),
        attempt,
        "SimpleStats API request failed."
    );
}
