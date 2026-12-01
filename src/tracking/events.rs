//! Events dispatched right before a tracking request is queued, carrying the exact payload sent to
//! the API. Listen to them to mirror the tracking elsewhere, such as in your logs:
//!
//! ```ignore
//! events.listen(async |event: Event<simplestats::events::PaymentTracked>| {
//!     tracing::info!(payload = %event.payload, "Payment sent to SimpleStats");
//! });
//! ```
//!
//! A listener error is reported and never stops the tracking.

use laravel::event::Event;
use serde_json::Value;

/// A visitor was tracked (`stats-visitor`).
#[derive(Event, Clone, Debug)]
pub struct VisitorTracked {
    pub payload: Value,
}

/// A registration was tracked (`stats-user`).
#[derive(Event, Clone, Debug)]
pub struct UserTracked {
    pub payload: Value,
}

/// A login was tracked (`stats-login`).
#[derive(Event, Clone, Debug)]
pub struct LoginTracked {
    pub payload: Value,
}

/// A payment was tracked (`stats-payment`).
#[derive(Event, Clone, Debug)]
pub struct PaymentTracked {
    pub payload: Value,
}

/// A custom event was tracked (`stats-custom-event`).
#[derive(Event, Clone, Debug)]
pub struct CustomEventTracked {
    pub payload: Value,
}

/// Custom properties were tracked (`stats-custom-properties`).
#[derive(Event, Clone, Debug)]
pub struct CustomPropertiesTracked {
    pub payload: Value,
}
