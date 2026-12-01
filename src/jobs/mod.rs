//! Queued jobs. `#[job]` registers them by name in a global registry, so a worker of the host
//! app finds them without any registration in the provider.

mod send_api_request;

pub use send_api_request::SendApiRequest;
