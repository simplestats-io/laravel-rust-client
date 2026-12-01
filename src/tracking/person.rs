use laravel::time::Timestamp;
use serde_json::{Map, Value};

use super::{TrackablePerson, format_time};
use crate::visit;

/// Who a payment, custom event or custom properties belong to: a registered user or an anonymous
/// visitor. Build it from a user with `Person::from(&user)` (or pass `&user` wherever an
/// `impl Into<Person>` is taken), and from a visitor with [`Visitor`].
#[derive(Clone, Debug, PartialEq)]
pub enum Person {
    /// A user of the application's user model, with the time it registered.
    User { key: Value, registered_at: Timestamp },
    /// A visitor, by its visitor hash.
    Visitor(String),
}

impl Person {
    /// Adds the user vs. visitor attribution to the payload (laravel-client
    /// `applyPersonAttribution`).
    pub(crate) fn attribute(&self, payload: &mut Map<String, Value>) {
        match self {
            Self::User { key, registered_at } => {
                payload.insert("stats_user_id".to_owned(), key.clone());
                payload.insert("stats_user_time".to_owned(), Value::from(format_time(*registered_at)));
            }
            Self::Visitor(hash) => {
                payload.insert("visitor_hash".to_owned(), Value::from(hash.as_str()));
            }
        }
    }

    /// Whether the API knows this person. A visitor the middleware never tracked (bot, blocked
    /// IP, excluded path) is unknown, so anything referencing its hash would only be dropped.
    pub(crate) async fn is_known(&self) -> bool {
        match self {
            Self::User { .. } => true,
            Self::Visitor(hash) => visit::is_tracked(hash).await,
        }
    }
}

impl<U: TrackablePerson> From<&U> for Person {
    fn from(user: &U) -> Self {
        Self::User {
            key: user.tracking_key(),
            registered_at: user.tracking_time(),
        }
    }
}

impl From<Visitor> for Person {
    fn from(visitor: Visitor) -> Self {
        Self::Visitor(visitor.0)
    }
}

/// An anonymous visitor, identified by its visitor hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visitor(String);

impl Visitor {
    pub fn new(visitor_hash: impl Into<String>) -> Self {
        Self(visitor_hash.into())
    }

    /// The visitor of the current request, when the middleware tracked one.
    pub fn current() -> Option<Self> {
        visit::current_visitor_hash().map(Self)
    }

    pub fn hash(&self) -> &str {
        &self.0
    }
}
