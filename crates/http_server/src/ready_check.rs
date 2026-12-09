//! A client for `GET /readyz`, for a health check in a place that has no `curl`.
//!
//! A container image that holds only the server binary has no shell and no HTTP client. Its
//! health check runs the binary again, and the binary asks the running server through this
//! module.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// The time the connection has to open. The server is on this machine or next to it, so a
/// connect that needs longer goes to an address that drops it.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// The time the server has to answer on an open connection. A probe handler does no work, so a
/// server that needs longer is not healthy.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// The most bytes of the answer that are read. The status line is in the first few.
const ANSWER_LIMIT: u64 = 1024;

/// The reason a server did not pass [`check_ready`].
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ReadyError {
    /// No server listens on the address, the connection did not open in one second, or it broke.
    #[error("failed to ask the probe listener on {addr}")]
    Unreachable {
        /// The address that was asked.
        addr: SocketAddr,
        /// The error from the operating system.
        #[source]
        source: io::Error,
    },
    /// The server accepted the connection and did not answer in time.
    #[error("no answer from the probe listener on {addr} in {} seconds", ANSWER_TIMEOUT.as_secs())]
    NoAnswer {
        /// The address that was asked.
        addr: SocketAddr,
    },
    /// The server closed the connection and sent nothing.
    #[error("the probe listener on {addr} closed the connection with no answer")]
    Closed {
        /// The address that was asked.
        addr: SocketAddr,
    },
    /// The server answered with a status other than `200`, or with a line that is not HTTP. It
    /// answers `503` while it shuts down.
    #[error("the server on {addr} is not ready: {status_line}")]
    NotReady {
        /// The address that was asked.
        addr: SocketAddr,
        /// The first line of the answer.
        status_line: String,
    },
}

/// Asks the probe listener of a running server for `GET /readyz`, and succeeds on a `200`.
///
/// `probes` is the address that the server was told to listen on, see
/// [`SocketAddrs::probes`](crate::SocketAddrs::probes). An unspecified address, such as
/// `0.0.0.0`, stands for every interface of the machine. It is asked on the loopback address of
/// the same family.
///
/// # Errors
///
/// Fails if the connection does not open in one second, if the server does not send a status
/// line in two more, or if that line is not an HTTP `200`. Only the first line of the answer is
/// read, so a peer that keeps the connection open does not delay the result.
///
/// # Examples
///
/// ```no_run
/// # async fn example() -> Result<(), http_server::ReadyError> {
/// http_server::check_ready(([0, 0, 0, 0], 3001).into()).await?;
/// println!("ready");
/// # Ok(())
/// # }
/// ```
pub async fn check_ready(probes: SocketAddr) -> Result<(), ReadyError> {
    let addr = reachable(probes);
    let stream = match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(source)) => return Err(ReadyError::Unreachable { addr, source }),
        Err(_) => {
            let source = io::Error::new(
                io::ErrorKind::TimedOut,
                format!("no connection in {} second", CONNECT_TIMEOUT.as_secs()),
            );
            return Err(ReadyError::Unreachable { addr, source });
        }
    };
    let status_line = answer(stream, addr).await?;
    if is_ok(&status_line) {
        Ok(())
    } else {
        Err(ReadyError::NotReady { addr, status_line })
    }
}

/// True for the status line of an HTTP/1 answer with the status `200`, such as
/// `HTTP/1.1 200 OK`.
fn is_ok(status_line: &str) -> bool {
    let mut words = status_line.split_whitespace();
    let version = words.next().unwrap_or_default();
    version.starts_with("HTTP/1.") && words.next() == Some("200")
}

/// The address to connect to for a listener that was bound to `listening`.
fn reachable(listening: SocketAddr) -> SocketAddr {
    let ip = match listening.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, listening.port())
}

/// Sends the request on an open connection and returns the first line of the answer, within
/// [`ANSWER_TIMEOUT`].
async fn answer(stream: TcpStream, addr: SocketAddr) -> Result<String, ReadyError> {
    match timeout(ANSWER_TIMEOUT, first_line(stream, addr)).await {
        Ok(Ok(line)) if line.is_empty() => Err(ReadyError::Closed { addr }),
        Ok(Ok(line)) => Ok(line),
        Ok(Err(source)) => Err(ReadyError::Unreachable { addr, source }),
        Err(_) => Err(ReadyError::NoAnswer { addr }),
    }
}

/// Reads up to the first line feed and no further: the peer may keep the connection open after
/// its answer, or reset it. The line is empty if the peer closed the connection and sent nothing.
async fn first_line(mut stream: TcpStream, addr: SocketAddr) -> io::Result<String> {
    let request = format!("GET /readyz HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut line = Vec::new();
    BufReader::new(stream.take(ANSWER_LIMIT))
        .read_until(b'\n', &mut line)
        .await?;
    Ok(String::from_utf8_lossy(&line).trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use axum::Router;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    use super::*;
    use crate::{Limits, Listeners, SocketAddrs, serve};

    const ANY_LOCAL_PORT: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

    /// Limits with a shutdown delay that outlasts the test, so that the probe listener stays
    /// open after the signal.
    fn long_shutdown_delay() -> Limits {
        Limits {
            shutdown_delay: Duration::from_secs(30),
            ..Limits::default()
        }
    }

    /// A listener that sends `answer` to the first connection and closes it.
    async fn answering(answer: &'static str) -> SocketAddr {
        let listener = TcpListener::bind(ANY_LOCAL_PORT).await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 512];
            let _ = stream.read(&mut request).await.unwrap();
            stream.write_all(answer.as_bytes()).await.unwrap();
        });
        addr
    }

    #[tokio::test]
    async fn a_serving_server_is_ready_until_the_shutdown_signal() {
        let addrs = SocketAddrs {
            api: ANY_LOCAL_PORT,
            probes: ANY_LOCAL_PORT,
        };
        let listeners = Listeners::bind(addrs, long_shutdown_delay()).await.unwrap();
        let probes = listeners.local_addrs().probes;
        let (stop, stopped) = oneshot::channel::<()>();
        tokio::spawn(async {
            serve(listeners, Router::new())
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await;
        });

        check_ready(probes).await.unwrap();

        // The shutdown delay keeps the probe listener open, and `/readyz` fails in it.
        stop.send(()).unwrap();
        let error = loop {
            match check_ready(probes).await {
                Ok(()) => tokio::task::yield_now().await,
                Err(error) => break error,
            }
        };
        assert!(
            matches!(&error, ReadyError::NotReady { status_line, .. } if status_line.contains("503")),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn a_status_other_than_200_is_not_ready() {
        let addr = answering("HTTP/1.1 204 No Content\r\n\r\n").await;
        let error = check_ready(addr).await.unwrap_err();
        assert!(
            matches!(&error, ReadyError::NotReady { status_line, .. } if status_line == "HTTP/1.1 204 No Content"),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn an_answer_that_is_not_http_is_not_ready() {
        // The second word is `200`, and the line is still not an HTTP status line.
        let addr = answering("220 200 ready\r\n").await;
        let error = check_ready(addr).await.unwrap_err();
        assert!(
            matches!(&error, ReadyError::NotReady { status_line, .. } if status_line == "220 200 ready"),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn a_connection_closed_with_no_answer_has_its_own_error() {
        let addr = answering("").await;
        let error = check_ready(addr).await.unwrap_err();
        assert!(matches!(error, ReadyError::Closed { .. }), "{error:?}");
        assert!(error.to_string().ends_with("with no answer"), "{error}");
    }

    #[tokio::test]
    async fn a_200_is_ready_while_the_peer_keeps_the_connection_open() {
        let listener = TcpListener::bind(ANY_LOCAL_PORT).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (close, closed) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\n").await.unwrap();
            // Like a proxy that ignores `Connection: close`.
            let _ = closed.await;
        });
        // Far below the answer timeout: the check does not wait for the end of the stream.
        timeout(Duration::from_millis(500), check_ready(addr))
            .await
            .expect("the check waited for the peer to close")
            .unwrap();
        drop(close);
    }

    #[tokio::test]
    async fn a_closed_port_is_unreachable() {
        // Bind and drop, so that the port is free and nothing listens on it.
        let addr = TcpListener::bind(ANY_LOCAL_PORT)
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let error = check_ready(addr).await.unwrap_err();
        assert!(
            matches!(error, ReadyError::Unreachable { addr: asked, .. } if asked == addr),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn a_server_that_accepts_and_does_not_answer_times_out() {
        let listener = TcpListener::bind(ANY_LOCAL_PORT).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (accepted, was_accepted) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _open = listener.accept().await.unwrap();
            accepted.send(()).unwrap();
            pending::<()>().await;
        });
        let stream = TcpStream::connect(addr).await.unwrap();
        was_accepted.await.unwrap();

        // Paused only now, with the connection open on both ends: the one timer that the clock
        // can jump to is the answer timeout.
        tokio::time::pause();
        let error = answer(stream, addr).await.unwrap_err();
        assert!(matches!(error, ReadyError::NoAnswer { .. }), "{error:?}");
    }

    #[test]
    fn only_an_http_200_status_line_is_ok() {
        for line in ["HTTP/1.1 200 OK", "HTTP/1.0 200 OK", "HTTP/1.1 200"] {
            assert!(is_ok(line), "{line}");
        }
        for line in [
            "HTTP/1.1 503 Service Unavailable",
            "HTTP/1.1 2000 OK",
            "220 200 ready",
            "200",
            "",
        ] {
            assert!(!is_ok(line), "{line}");
        }
    }

    #[test]
    fn an_unspecified_address_is_asked_on_loopback() {
        let cases = [
            ("0.0.0.0:3001", "127.0.0.1:3001"),
            ("[::]:3001", "[::1]:3001"),
            ("10.0.0.7:3001", "10.0.0.7:3001"),
            ("[::1]:3001", "[::1]:3001"),
        ];
        for (listening, expected) in cases {
            let listening: SocketAddr = listening.parse().unwrap();
            assert_eq!(reachable(listening), expected.parse().unwrap());
        }
    }
}
