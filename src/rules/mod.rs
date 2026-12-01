//! The tracking rules shared with the backend and the other clients. They are ports of
//! php-client's `src/Rules` and are tested against the same fixed vectors: change a rule only
//! together with php-client.

pub mod bot;
pub mod host;
pub mod page_path;
pub mod page_view;
pub mod subscription_interval;
pub mod tracking_codes;
pub mod visitor_hash;

pub use subscription_interval::SubscriptionInterval;
