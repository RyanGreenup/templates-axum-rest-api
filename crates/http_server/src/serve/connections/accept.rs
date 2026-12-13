//! Accept the next connection, retrying after errors.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::time::sleep;

use super::places::{Place, Vacancy};

/// The delay before a retry, after an accept error that is not about one client.
///
/// The delay allows time for resources such as file descriptors to become available.
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);

pub(super) struct Accepted {
    pub(super) stream: TcpStream,
    /// The load balancer or reverse proxy address, when one connects to the server.
    pub(super) peer: SocketAddr,
    pub(super) place: Place,
}

/// Accept the next connection queued on `listener` into a reserved `vacancy`.
///
/// The kernel completes the TCP handshake and queues the connection before acceptance.
/// Reserving a place first prevents accepted connections from exceeding the resource cap.
///
/// Retry immediately after a client-specific error. Log other errors and retry after
/// [`ACCEPT_BACKOFF`].
pub(super) async fn accept_into(vacancy: Vacancy, listener: &TcpListener) -> Accepted {
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                // Small responses are written at once, so Nagle's algorithm adds latency.
                if let Err(error) = stream.set_nodelay(true) {
                    tracing::debug!(%peer, %error, "set_nodelay failed");
                }
                return Accepted {
                    stream,
                    peer,
                    place: vacancy.occupy(),
                };
            }
            Err(error) if client_gave_up(&error) => {}
            Err(error) => {
                tracing::error!(%error, "accept failed");
                sleep(ACCEPT_BACKOFF).await;
            }
        }
    }
}

fn client_gave_up(error: &io::Error) -> bool {
    use io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset};
    matches!(
        error.kind(),
        ConnectionAborted | ConnectionRefused | ConnectionReset
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_errors_about_one_client_skip_the_backoff() {
        assert!(client_gave_up(&io::ErrorKind::ConnectionAborted.into()));
        assert!(client_gave_up(&io::ErrorKind::ConnectionReset.into()));
        assert!(!client_gave_up(&io::ErrorKind::OutOfMemory.into()));
        // What "too many open files" maps to.
        assert!(!client_gave_up(&io::Error::from_raw_os_error(24)));
    }
}
