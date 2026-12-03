use laravel::config::Section;
use laravel::container::Inject;
use laravel::queue::{Attempt, Queueable, job};
use laravel::time::{ToSpan, ZonedDateTimeArithmetic};
use serde_json::{Value, json};

use super::buffer::{PageViewBuffer, View};
use crate::api::{self, Endpoint};
use crate::config::Config;

/// About 22 hours in total. The API keeps batch ids for 72 hours, so a retry can never be booked
/// twice, and views do not trickle into old buckets. Must match `tries` on `#[job]`.
const TRIES: u32 = 9;

/// Seconds to wait before the next attempt, by attempt number (1-based).
const BACKOFF: [i64; 8] = [5, 10, 60, 600, 3600, 3 * 3600, 6 * 3600, 12 * 3600];

/// A sealed batch of buffered page views (`meta.mode` `worker`, the mode of laravel-client's
/// buffered batches). The batch id is fixed when the batch is sealed, so every retry and every
/// duplicate delivery of the queue carries the same id and the API books the batch only once.
#[derive(Debug, Queueable)]
pub struct SendPageViews {
    pub batch_id: String,
    pub views: Vec<View>,
}

#[job(name = "simplestats.send_page_views", tries = 9)]
impl SendPageViews {
    async fn handle(self, config: Section<Config>, buffer: Inject<PageViewBuffer>, attempt: &Attempt) {
        if buffer.is_paused_shared().await {
            return;
        }

        let response = api::request(&config)
            .post(Endpoint::Views.path())
            .json(self.payload())
            .await;

        let response = match response {
            Ok(response) if response.successful() => {
                if let Some(pause) = response.json::<Value>().ok().as_ref().and_then(pause_seconds) {
                    buffer.pause_for(pause).await;
                }
                return;
            }
            Ok(response) => Some(response),
            Err(_) => None,
        };
        let status = response.as_ref().map(|response| response.status().as_u16());

        // 4xx except 429: the API rejected the batch itself, a retry cannot help.
        if status.is_some_and(|status| (400..500).contains(&status) && status != 429) || attempt.number() >= TRIES {
            tracing::warn!(route = %Endpoint::Views, status, "SimpleStats page views could not be sent.");
            attempt.delete();
            return;
        }

        if let Some(response) = &response
            && config.log_errors
        {
            tracing::error!(
                route = %Endpoint::Views,
                status = response.status().as_u16(),
                body = %response.text(),
                attempt = attempt.number(),
                "SimpleStats API request failed."
            );
        }

        attempt.release(backoff(attempt.number()));
    }
}

impl SendPageViews {
    pub(crate) fn new(batch_id: String, views: Vec<View>) -> Self {
        Self { batch_id, views }
    }

    pub fn payload(&self) -> Value {
        json!({
            "batch_id": self.batch_id,
            "views": self.views,
            "meta": { "mode": "worker" },
        })
    }
}

pub(super) fn pause_seconds(body: &Value) -> Option<i64> {
    let pause = body.get("pause")?;
    let seconds = pause
        .as_i64()
        .or_else(|| pause.as_f64().map(|seconds| seconds as i64))
        .or_else(|| pause.as_str().and_then(|seconds| seconds.trim().parse().ok()))?;

    (seconds > 0).then_some(seconds)
}

fn backoff(attempt: u32) -> ZonedDateTimeArithmetic {
    let index = (attempt.saturating_sub(1) as usize).min(BACKOFF.len() - 1);

    BACKOFF[index].seconds().into()
}
