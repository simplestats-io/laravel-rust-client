// Each test file compiles this module on its own and uses only part of it...
#![allow(dead_code)]

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use simplestats::SimplestatsServiceProvider;

pub fn configure() -> ApplicationBuilder {
    without_credentials().with_envs([
        ("SIMPLESTATS_API_URL", "https://simplestats.test/api/v1/"),
        ("SIMPLESTATS_API_TOKEN", "test-token"),
    ])
}

pub fn without_credentials() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(SimplestatsServiceProvider::new());
        })
}

pub fn create() -> Application {
    configure().create()
}

pub fn create_without_token() -> Application {
    configure().with_envs([("SIMPLESTATS_API_TOKEN", "")]).create()
}
