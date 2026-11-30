//! Core library for `axum-1`: an HTTP service that keeps a registry of users.
//!
//! All logic lives here so that it can be tested without a process boundary.
//! The `cli` crate only parses arguments, owns the async runtime and prints.
//!
//! The modules are layers, from innermost to outermost:
//!
//! - `domain` holds the data types and their validation.
//! - `service` holds the operations on them.
//! - `adapter` exposes the operations over HTTP.
//! - `app` binds a socket and runs the HTTP interface.
//!
//! A layer imports its own layer or a lower one. `tests/architecture.rs` fails
//! on an import that points up.
//!
//! # Examples
//!
//! ```no_run
//! # async fn example() -> Result<(), axum_1::ServerError> {
//! use axum_1::{Limits, Server, shutdown_signal};
//!
//! let api = ([127, 0, 0, 1], 3000).into();
//! let probes = ([127, 0, 0, 1], 3001).into();
//! let server = Server::bind(api, probes, Limits::default()).await?;
//! println!("listening on http://{}", server.local_addr());
//! println!("probes on http://{}", server.probe_addr());
//! server.run(shutdown_signal()).await;
//! # Ok(())
//! # }
//! ```

mod adapter;
mod app;
mod domain;
mod service;

pub use crate::app::{Limits, Server, ServerError, shutdown_signal};
