//! Core library for `axum-1`.
//!
//! All logic lives here so that it can be tested without a process boundary.
//! The `cli` crate only parses arguments and prints results.
//!
//! The modules are layers: `domain` holds the data types and `service` holds
//! the operations on them. `tests/architecture.rs` fails if `domain` imports
//! `service`.

mod domain;
mod server;
mod service;

pub use crate::domain::Sum;
pub use crate::service::add;
pub use server::{ServerError, serve};
