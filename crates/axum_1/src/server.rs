use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddrV4};

use axum::Router;
use axum::response::Html;
use axum::routing::get;
use thiserror::Error;

#[tokio::main]
/// Runs the HTTP server at the specified address. If no address is supplied,
/// the server listens on `127.0.0.1` at a port selected by the OS.
///
/// # Usage
///
/// To listen on local host at a random port:
///
/// ```no_run
/// # use std::net::{Ipv4Addr, SocketAddrV4};
/// # use axum_1::serve;
/// serve(Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))).unwrap();
/// ```
///
/// To listen on `0.0.0.0` at port 1234:
///
/// ```no_run
/// # use std::net::{Ipv4Addr, SocketAddrV4};
/// # use axum_1::serve;
/// serve(Some(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 1234))).unwrap();
/// ```
///
///
/// # Errors
///
/// Returns a [`ServerError`] if the listener fails to bind or report its local
/// address, or if the startup message cannot be written to standard output.
///
/// # Panics
///
/// Panics if the Tokio runtime cannot start or this function is called from
/// within an existing Tokio runtime.
pub async fn serve(listen_address: Option<SocketAddrV4>) -> Result<(), ServerError> {
    let app = Router::new().route("/", get(handler));
    let address = listen_address.unwrap_or(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|source| ServerError::Bind { address, source })?;
    let local_address = listener
        .local_addr()
        .map_err(|source| ServerError::LocalAddress { address, source })?;
    writeln!(io::stdout().lock(), "listening on {local_address}")
        .map_err(ServerError::StartupMessage)?;

    // Axum's serve future does not complete or return socket errors.
    let _ = axum::serve(listener, app).await;
    Ok(())
}

async fn handler() -> Html<&'static str> {
    Html("<h1>Hello, World!<h1>")
}

/// An error that prevented the HTTP server from starting.
#[derive(Debug, Error)]
pub enum ServerError {
    /// The TCP listener could not bind to the requested address.
    #[error("Failed to bind the HTTP listener to {address}: {source}{hint}", hint = bind_hint(.source))]
    Bind {
        /// The requested listen address.
        address: SocketAddrV4,
        /// The underlying socket error.
        #[source]
        source: io::Error,
    },
    /// The listener bound successfully but could not report its local address.
    #[error("Bound the HTTP listener to {address}, but failed to read its local address: {source}")]
    LocalAddress {
        /// The requested listen address.
        address: SocketAddrV4,
        /// The underlying socket error.
        #[source]
        source: io::Error,
    },
    /// The server could not write its startup message to standard output.
    #[error("Failed to write the HTTP server startup message to standard output: {0}")]
    StartupMessage(#[source] io::Error),
}

fn bind_hint(source: &io::Error) -> &'static str {
    if source.kind() == io::ErrorKind::AddrInUse {
        ". Free the port before restarting the server."
    } else {
        ""
    }
}
