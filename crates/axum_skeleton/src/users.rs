//! Define the user registry's types, operations, and routes.
//!
//! Each layer imports only its own or a lower layer. `tests/architecture.rs`
//! checks this constraint. The rest of the crate sees only [`routes`].

mod adapter;
mod domain;
mod service;

pub(crate) use self::adapter::routes;
