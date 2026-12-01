use laravel::config::{Config as AppConfig, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::config::Config;
use crate::tracking::{ResolvesVisitorCustomProperties, TrackablePayment, TrackablePerson};
use crate::{commands, middleware, page_views, rules, tracking};

/// Registers SimpleStats in a Laravel for Rust application:
///
/// ```ignore
/// .with_providers(|providers| {
///     providers.add(simplestats::SimplestatsServiceProvider::new().track_users::<User>());
/// })
/// ```
#[derive(Default)]
pub struct SimplestatsServiceProvider {
    /// Registrations that need the application's own types, such as its user model.
    typed: Vec<fn(&mut Registrar)>,
    tracking: tracking::Registry,
}

impl SimplestatsServiceProvider {
    pub fn new() -> Self {
        Self::default()
    }

    /// Tracks a registration whenever a `U` is created, and the session logins of `U`s.
    #[must_use]
    pub fn track_users<U: TrackablePerson>(mut self) -> Self {
        self.typed.push(tracking::users::register::<U>);
        self.tracking.session_login = Some(tracking::logins::session_login::<U>);
        self
    }

    /// Tracks a payment whenever a `P` is created.
    #[must_use]
    pub fn track_payments<P: TrackablePayment>(mut self) -> Self {
        self.typed.push(tracking::payments::register::<P>);
        self
    }

    /// Resolves custom properties for every newly tracked visitor.
    #[must_use]
    pub fn resolve_visitor_properties<R: ResolvesVisitorCustomProperties>(mut self, resolver: R) -> Self {
        self.tracking.visitor_properties = Some(tracking::properties::boxed(resolver));
        self
    }
}

impl ServiceProvider for SimplestatsServiceProvider {
    fn config(&self, config: &mut AppConfig, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    // Each feature registers itself from its own module, so features can change independently...
    fn register(&self, app: &mut Registrar) {
        commands::register(app);

        if !app.config().section::<Config>().enabled {
            return;
        }

        middleware::register(app);
        tracking::register(app, &self.tracking);
        page_views::register(app);

        for register in &self.typed {
            register(app);
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config();

        if config.section::<Config>().enabled && config.app.env.is_production() {
            std::thread::spawn(rules::bot::warm);
        }

        Ok(())
    }
}
