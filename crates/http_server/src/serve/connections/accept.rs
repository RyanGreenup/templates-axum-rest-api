//! Takes the next connection off a listening socket, past the errors on the way.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::time::sleep;

use super::places::{Place, Vacancy};

/// Duration to pause after an accept error that is not the client's fault.
///
/// Such an error is usually insufficient file descriptors, so the retry must wait for them to
/// come available.
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);

pub(super) struct Accepted {
    pub(super) stream: TcpStream,
    /// Usually the load balancer / reverse proxy, not the end user.
    pub(super) peer: SocketAddr,
    pub(super) place: Place,
}

/// Returns the next connection that the kernel has queued on `listener`.
///
/// It takes a [`Vacancy`] because the kernel completes the TCP handshake and queues the
/// connection before this is called. A connection accepted with no place to serve it would hold
/// a descriptor and memory over the cap.
///
/// This does not return an error, instead it waits, retrying, until an accept succeeds. An error
/// about one client that gave up in the queue is skipped at once, i.e. if a client died waiting
/// in line they're pulled out of line and the next client is served, much like _RTA_ /
/// _Vic Roads_. Any other error is logged and tried again after a duration of [`ACCEPT_BACKOFF`].
pub(super) async fn accept_into(vacancy: Vacancy, listener: &TcpListener) -> Accepted {
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                // Responses are small and written at once, so the delay that
                // Nagle's algorithm adds only costs latency.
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
