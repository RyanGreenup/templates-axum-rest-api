//! The user registry: its data types, its operations and its routes.
//!
//! The modules are layers, from innermost to outermost. A layer imports its own layer or a lower
//! one, and `tests/architecture.rs` fails on an import that points up.
//!
//! The rest of the crate sees only [`routes`].

mod adapter;
mod domain;
mod service;

pub(crate) use self::adapter::routes;
