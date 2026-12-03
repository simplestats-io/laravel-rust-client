//! Payment tracking for the application's payment model.

use std::future::Future;

use laravel::container::Registrar;
use laravel::event::Event;
use laravel::model::{Changes, Created, Model, Updated};
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use super::events::PaymentTracked;
use super::{Person, amount, catch_panic, format_time, has_usable_key, model_created_at, model_key, now, send};
use crate::api::Endpoint;
use crate::rules::subscription_interval::SubscriptionInterval;

/// The subscription a recurring payment belongs to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackingSubscription {
    /// The plan's name, such as `pro`.
    pub plan: Option<String>,
    /// The billing interval.
    pub interval: Option<SubscriptionInterval>,
}

/// The application's payment model. Register it with
/// `SimplestatsServiceProvider::new().track_payments::<Payment>()`; every created payment is then
/// tracked.
///
/// ```ignore
/// impl simplestats::TrackablePayment for Payment {
///     async fn tracking_person(&self) -> laravel::Result<Person> {
///         let user = User::find_or_fail(self.user_id).await?;
///         Ok(Person::from(&user))
///     }
///
///     fn tracking_gross(&self) -> f64 { self.gross as f64 }
///     fn tracking_net(&self) -> f64 { self.net as f64 }
///     fn tracking_currency(&self) -> String { self.currency.clone() }
/// }
/// ```
///
/// Like [`TrackablePerson`](super::TrackablePerson), a payment can wait for a condition (such as
/// a completed status) with `passes_tracking_condition` and `tracking_condition_changed`.
pub trait TrackablePayment: Model {
    /// The user or visitor who paid. A user gets the payment attributed to its registration, a
    /// visitor to its visit. An error is reported and the payment is tracked without attribution.
    fn tracking_person(&self) -> impl Future<Output = laravel::Result<Person>> + Send;

    /// The gross amount in cents ($1 = 100).
    fn tracking_gross(&self) -> f64;

    /// The net amount in cents ($1 = 100).
    fn tracking_net(&self) -> f64;

    /// The ISO-4217 currency code, such as `EUR`.
    fn tracking_currency(&self) -> String;

    /// The subscription of a recurring payment, `None` for a one-time payment.
    fn tracking_subscription(&self) -> Option<TrackingSubscription> {
        None
    }

    /// The id SimpleStats knows the payment by. Defaults to the model's key.
    fn tracking_key(&self) -> Value {
        model_key(self)
    }

    /// When the payment happened. Defaults to `created_at`, or now for a model without one.
    fn tracking_time(&self) -> Timestamp {
        model_created_at(self).unwrap_or_else(now)
    }

    /// Whether the payment may be tracked yet, such as once its status is `completed`.
    fn passes_tracking_condition(&self) -> bool {
        true
    }

    /// Whether an update changed a column the condition depends on.
    fn tracking_condition_changed(&self, changes: &Changes<Self>) -> bool {
        let _ = changes;
        false
    }
}

pub(crate) fn register<P: TrackablePayment>(app: &mut Registrar) {
    app.events().listen(payment_created::<P>);
    app.events().listen(payment_updated::<P>);
}

// Listener errors and panics fail the `create!` of the host app, so these never return or
// unwind with one...
async fn payment_created<P: TrackablePayment>(event: Event<Created<P>>) {
    catch_panic(async {
        if event.model.passes_tracking_condition() {
            track_payment(&event.model).await;
        }
    })
    .await;
}

async fn payment_updated<P: TrackablePayment>(event: Event<Updated<P>>) {
    let payment = &event.model;

    catch_panic(async {
        if payment.tracking_condition_changed(&event.changes) && payment.passes_tracking_condition() {
            track_payment(payment).await;
        }
    })
    .await;
}

/// Tracks `payment` (laravel-client `trackPayment`). Payments are never dropped client-side, also
/// not for a visitor the middleware never tracked.
pub async fn track_payment<P: TrackablePayment>(payment: &P) {
    let id = payment.tracking_key();

    if !has_usable_key::<P>(&id) {
        return;
    }

    let subscription = payment.tracking_subscription().unwrap_or_default();

    let mut payload = Map::new();
    payload.insert("id".to_owned(), id);
    payload.insert("gross".to_owned(), amount(payment.tracking_gross()));
    payload.insert("net".to_owned(), amount(payment.tracking_net()));
    payload.insert("currency".to_owned(), Value::from(payment.tracking_currency()));
    payload.insert(
        "subscription_interval".to_owned(),
        Value::from(subscription.interval.map(SubscriptionInterval::as_str)),
    );
    payload.insert("subscription_plan".to_owned(), Value::from(subscription.plan));
    payload.insert("time".to_owned(), Value::from(format_time(payment.tracking_time())));

    match payment.tracking_person().await {
        Ok(person) => person.attribute(&mut payload),
        Err(error) => laravel::report(error),
    }

    let payload = Value::Object(payload);

    send(Endpoint::Payment, payload.clone(), PaymentTracked { payload }).await;
}
