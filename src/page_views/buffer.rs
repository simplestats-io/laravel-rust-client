//! The in-process buffer of page views, as laravel-client's `PageViewBuffer` and `PageViewState`.
//!
//! Unlike PHP, the web server is a long-running process, so it buffers the views of its own
//! requests itself (laravel-client buffers in the queue worker instead). A tick seals the buffer
//! once a minute into batches with a fixed batch id and queues them as `SendPageViews` jobs.
//! Every process (several servers behind a balancer) buffers and sends its own views.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use laravel::time::ToSpan;
use serde::{Deserialize, Serialize};

use super::job::SendPageViews;
use super::settings::{MAX_BATCH_ENTRIES, MAX_PER_VISITOR_DAY};

/// The pause from a `pause` answer of the API, shared through the cache: the job that reads it
/// runs in a queue worker, the buffer lives in the server process.
pub(crate) const PAUSE_CACHE_KEY: &str = "simplestats:page_views:paused_until";

/// Distinct (visitor, minute, page) entries kept until the next flush; views of new entries
/// beyond it are dropped, so a flood of requests cannot grow the memory without bound.
const MAX_BUFFERED_ENTRIES: usize = 10_000;

/// Views of sealed batches whose push to the queue failed; the oldest batches are dropped first.
const MAX_PENDING_VIEWS: usize = 10_000;

/// The API rejects an item with more views.
const MAX_VIEWS_PER_ENTRY: u32 = 1000;

/// Visitors whose daily count and last page are remembered for the dedup and the daily cap.
const MAX_TRACKED_VISITORS: usize = 50_000;

const MAX_PAGE_LENGTH: usize = 255;

const MAX_PAUSE_SECONDS: i64 = 86_400;

const REPORT_EVERY_SECONDS: i64 = 300;

const SECONDS_PER_DAY: i64 = 86_400;

/// One item of a `/stats-views` batch: visitor hash, minute bucket (Unix seconds, UTC), number of
/// views, page path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub h: String,
    pub t: i64,
    pub n: u32,
    pub p: String,
}

#[derive(Debug)]
struct Batch {
    batch_id: String,
    views: Vec<View>,
}

struct VisitorDay {
    day: i64,
    count: u32,
    last_page: u64,
}

#[derive(Default)]
struct State {
    entries: HashMap<(String, i64, String), u32>,
    pending: VecDeque<Batch>,
    visitors: HashMap<String, VisitorDay>,
}

/// The page views of this process, bound once in the container (`page_views::bind`), so
/// every application in a process (tests, several apps) has its own buffer and pause.
pub(crate) struct PageViewBuffer {
    state: Mutex<State>,
    paused_until: AtomicI64,
    last_report_at: AtomicI64,
}

impl Default for PageViewBuffer {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            paused_until: AtomicI64::new(0),
            last_report_at: AtomicI64::new(i64::MIN),
        }
    }
}

impl PageViewBuffer {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts one view unless it repeats the visitor's last counted page or the daily cap is
    /// reached. `at` is the request time, the view lands in its minute bucket.
    pub(crate) fn record(&self, visitor_hash: &str, page: &str, at: i64) {
        if visitor_hash.is_empty() || visitor_hash.len() > 64 || self.is_paused(at) {
            return;
        }

        let Some(page) = page_path(page) else {
            return;
        };

        let mut state = self.state();
        let key = (visitor_hash.to_owned(), at.div_euclid(60) * 60, page);

        // Checked before the visitor is counted: a view dropped here must not count toward the
        // dedup and the daily cap, or the visitor's next view of the page would be lost too.
        if state.entries.len() >= MAX_BUFFERED_ENTRIES && !state.entries.contains_key(&key) {
            return;
        }

        if !state.count_visitor(visitor_hash, at.div_euclid(SECONDS_PER_DAY), &key.2) {
            return;
        }

        let views = state.entries.entry(key).or_default();
        *views = (*views + 1).min(MAX_VIEWS_PER_ENTRY);
    }

    /// Seals the buffer into batches and queues them. A batch whose push fails, or is cut off by
    /// the shutdown deadline, stays pending with the same batch id and is pushed again on the
    /// next flush.
    pub(crate) async fn flush(&self, active: bool, queue: &str) {
        self.refresh_pause().await;

        if !active || self.is_paused(now()) {
            self.clear();
            return;
        }

        self.seal();

        loop {
            let Some(job) = self
                .state()
                .pending
                .front()
                .map(|batch| SendPageViews::new(batch.batch_id.clone(), batch.views.clone()))
            else {
                break;
            };

            let batch_id = job.batch_id.clone();

            if let Err(error) = job.dispatch().on_queue(queue).await {
                self.report(error);
                break;
            }

            let mut state = self.state();
            if state.pending.front().is_some_and(|batch| batch.batch_id == batch_id) {
                state.pending.pop_front();
            }
        }
    }

    /// Stops counting and sending for `seconds` (at most a day), in this process right away and
    /// in the others once their next flush reads the cache.
    pub(crate) async fn pause_for(&self, seconds: i64) {
        let seconds = seconds.clamp(1, MAX_PAUSE_SECONDS);
        let until = now() + seconds;

        self.paused_until.fetch_max(until, Ordering::Relaxed);
        self.clear();

        // Without a shared cache the pause still holds for this process.
        let _ = laravel::cache::put(PAUSE_CACHE_KEY, until, seconds.seconds()).await;
    }

    /// Whether a pause holds, after reading the shared one from the cache.
    pub(crate) async fn is_paused_shared(&self) -> bool {
        self.refresh_pause().await;

        self.is_paused(now())
    }

    fn is_paused(&self, now: i64) -> bool {
        self.paused_until.load(Ordering::Relaxed) > now
    }

    async fn refresh_pause(&self) {
        if let Ok(Some(until)) = laravel::cache::get::<i64>(PAUSE_CACHE_KEY).await {
            self.paused_until.fetch_max(until, Ordering::Relaxed);
        }
    }

    fn seal(&self) {
        let mut state = self.state();

        if state.entries.is_empty() {
            return;
        }

        let mut views: Vec<View> = state
            .entries
            .drain()
            .map(|((h, t, p), n)| View { h, t, n, p })
            .collect();
        views.sort_by(|a, b| (a.t, &a.h, &a.p).cmp(&(b.t, &b.h, &b.p)));

        let mut views = views.into_iter().peekable();

        while views.peek().is_some() {
            state.pending.push_back(Batch {
                batch_id: laravel::str::uuid7().to_string(),
                views: views.by_ref().take(MAX_BATCH_ENTRIES).collect(),
            });
        }

        let mut total: usize = state.pending.iter().map(|batch| batch.views.len()).sum();

        while total > MAX_PENDING_VIEWS && state.pending.len() > 1 {
            if let Some(dropped) = state.pending.pop_front() {
                total -= dropped.views.len();
            }
        }
    }

    fn clear(&self) {
        let mut state = self.state();
        state.entries.clear();
        state.pending.clear();
    }

    /// Runs in every tick, a broken setup must not flood the error tracker with one report a
    /// minute.
    fn report(&self, error: laravel::Error) {
        let now = now();
        let last = self.last_report_at.load(Ordering::Relaxed);

        if now.saturating_sub(last) >= REPORT_EVERY_SECONDS
            && self
                .last_report_at
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            laravel::report(error);
        }
    }

    #[cfg(test)]
    pub(crate) fn buffered(&self) -> Vec<View> {
        let mut views: Vec<View> = self
            .state()
            .entries
            .iter()
            .map(|((h, t, p), n)| View {
                h: h.clone(),
                t: *t,
                n: *n,
                p: p.clone(),
            })
            .collect();
        views.sort_by(|a, b| (a.t, &a.h, &a.p).cmp(&(b.t, &b.h, &b.p)));
        views
    }

    #[cfg(test)]
    pub(crate) fn pending_batch_ids(&self) -> Vec<String> {
        self.state()
            .pending
            .iter()
            .map(|batch| batch.batch_id.clone())
            .collect()
    }
}

/// The shared pause end (Unix seconds), if one is stored.
pub(crate) async fn paused_until() -> Option<i64> {
    laravel::cache::get::<i64>(PAUSE_CACHE_KEY)
        .await
        .ok()
        .flatten()
        .filter(|until| *until > now())
}

impl State {
    fn count_visitor(&mut self, visitor_hash: &str, day: i64, page: &str) -> bool {
        let page_key = {
            let mut hasher = DefaultHasher::new();
            page.hash(&mut hasher);
            hasher.finish()
        };

        if self.visitors.len() >= MAX_TRACKED_VISITORS && !self.visitors.contains_key(visitor_hash) {
            self.visitors.retain(|_, visitor| visitor.day >= day);

            if self.visitors.len() >= MAX_TRACKED_VISITORS {
                self.visitors.clear();
            }
        }

        match self.visitors.entry(visitor_hash.to_owned()) {
            Entry::Vacant(entry) => {
                entry.insert(VisitorDay {
                    day,
                    count: 1,
                    last_page: page_key,
                });
                true
            }
            Entry::Occupied(mut entry) => {
                let visitor = entry.get_mut();

                if visitor.day != day {
                    *visitor = VisitorDay {
                        day,
                        count: 0,
                        last_page: 0,
                    };
                } else if visitor.count >= MAX_PER_VISITOR_DAY || visitor.last_page == page_key {
                    return false;
                }

                visitor.count += 1;
                visitor.last_page = page_key;
                true
            }
        }
    }
}

/// The path without query and fragment, normalized like the backend does it, cut to 255 chars.
fn page_path(page: &str) -> Option<String> {
    let page = page.split(['?', '#']).next().unwrap_or_default();

    if !page.starts_with('/') {
        return None;
    }

    crate::rules::page_path::normalize(Some(page)).map(|page| page.chars().take(MAX_PAGE_LENGTH).collect())
}

fn now() -> i64 {
    laravel::now().timestamp().as_second()
}
