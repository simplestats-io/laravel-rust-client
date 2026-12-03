//! SimpleStats for Laravel Rust: server-side analytics of visitors, registrations, logins,
//! payments and page views. See `ARCHITECTURE.md` for the module layout.

pub mod api;
mod commands;
pub mod config;
pub mod jobs;
mod limits;
mod middleware;
mod page_views;
mod provider;
pub mod rules;
pub mod tracking;
pub mod visit;

pub use config::Config;
pub use provider::SimplestatsServiceProvider;
pub use rules::subscription_interval::SubscriptionInterval;
pub use tracking::events;
pub use tracking::{
    Person, ResolvesVisitorCustomProperties, TrackablePayment, TrackablePerson, TrackingSubscription, Visitor,
    track_custom_event, track_custom_properties, track_login,
};
