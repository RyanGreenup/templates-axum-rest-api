//! Takes the next connection from the socket, past the errors on the way.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::time::sleep;

/// The pause after an accept error that is not the fault of one client. The
/// usual cause is that the process has no file descriptors left, and a retry
/// without a pause would spin on the same error.
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);

/// Waits for the next connection and prepares its socket.
///
/// An accept error does not end the wait. An error about one client that gave
/// up in the queue is skipped at once. Any other error is logged, and the next
/// try comes after [`ACCEPT_BACKOFF`].
pub(super) async fn accept(listener: &TcpListener) -> (TcpStream, SocketAddr) {
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                // Responses are small and written at once, so the delay that
                // Nagle's algorithm adds only costs latency.
                if let Err(error) = stream.set_nodelay(true) {
                    tracing::debug!(%peer, %error, "set_nodelay failed");
                }
                return (stream, peer);
            }
            Err(error) if client_gave_up(&error) => {}
            Err(error) => {
                tracing::error!(%error, "accept failed");
                sleep(ACCEPT_BACKOFF).await;
            }
        }
    }
}

/// Whether an accept error is about one connection that the client dropped
/// while it waited in the queue. The next accept can succeed at once.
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
