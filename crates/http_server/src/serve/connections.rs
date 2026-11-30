//! Accepts the connections of one socket, serves a router on them, and drains them at the end.

mod accept;
mod drain;
mod places;

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use hyper::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tower::ServiceExt;

use self::accept::{Accepted, accept_into};
use self::drain::Drain;
pub(super) use self::places::Places;

#[derive(Clone, Copy, Debug)]
pub(super) struct ConnectionTimeouts {
    /// The time a client has to send the headers of each request, which is also the longest time
    /// that a keep-alive connection stays idle. This goes to Hyper's `header_read_timeout`.
    pub(super) header_read: Duration,
    /// The time open connections have to finish after the listener stops accepting.
    pub(super) drain: Duration,
}

/// Serves `router` until `stop_accepting` resolves. Thereafter it stops accepting, lets the
/// requests in progress finish, and returns when all connections are closed or `timeouts.drain`
/// is over, whichever comes first.
///
/// A maximum of `places.limit()` connections may be open at once. The caller can
/// keep a clone of `places` to read the count.
///
/// When `timeouts.drain` ends the wait, the tasks for those connections remain
/// open, they are not stopped and will run until their connections end or the
/// runtime is dropped, both of which occur when the process exits next. A caller
/// that exists after this must expect the tasks to hold their sockets and clones of
/// the router for as long as their clients stay.
///
/// A handler can read the address of the peer with the `ConnectInfo<SocketAddr>`
/// extractor. Behind a load balancer the peer will be the balancer, so every
/// request shows the same few addresses. The address of the client is in the header
/// added by the balancer, such as `X-Forwarded-For`, and a handler that logs or
/// limits per client should read that.
pub(super) async fn serve_connections(
    listener: TcpListener,
    router: Router,
    places: Places,
    timeouts: ConnectionTimeouts,
    stop_accepting: impl Future<Output = ()>,
) {
    let mut http1 = http1::Builder::new();
    http1
        .timer(TokioTimer::new())
        .header_read_timeout(timeouts.header_read);
    let drain = Drain::new();

    let accept_and_spawn = async {
        // The excess waits in the queue of the socket. This protects the process from running out
        // of file descriptors and memory if more connections arrive than can be held.
        while let Some(vacancy) = places.next_vacancy().await {
            let Accepted {
                stream,
                peer,
                place,
            } = accept_into(vacancy, &listener).await;
            // Cloning is cheap: an axum router is a wrapper on an `Arc`.
            let service = router
                .clone()
                .map_request(move |mut request: Request<Incoming>| {
                    request.extensions_mut().insert(ConnectInfo(peer));
                    request.map(Body::new)
                });
            let connection = drain.track(
                http1.serve_connection(TokioIo::new(stream), TowerToHyperService::new(service)),
            );
            // Not awaited inline: a slow client would freeze out everyone else until
            // `header_read` expires.
            tokio::spawn(async move {
                if let Err(error) = connection.await {
                    tracing::debug!(%peer, %error, "connection ended with an error");
                }
                drop(place);
            });
        }
    };
    tokio::select! {
        () = accept_and_spawn => {}
        () = stop_accepting => {}
    }

    // Closed before the drain, so new clients go to another replica instead of lining up just as
    // we close up shop.
    drop(listener);
    drain.finish_within(timeouts.drain).await;
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::num::NonZeroUsize;
    use std::sync::Arc;

    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::{Notify, oneshot};
    use tokio::task::JoinHandle;
    use tokio::time::{sleep, timeout};

    use super::*;

    /// Upper bound of a test duration. Anything longer is assumed to fail.
    ///
    /// May need to review this for e.g. GitHub Actions.
    const TOO_LONG: Duration = Duration::from_secs(10);

    /// A limit that a test must not reach. It is far above `TOO_LONG`, so a
    /// test that waits for it fails on `TOO_LONG` first, also on a slow
    /// machine.
    const NEVER: Duration = Duration::from_mins(10);

    /// Long enough for the server to answer if it is going to.
    const A_MOMENT: Duration = Duration::from_millis(100);

    /// A listener that runs in a task until `stop` is sent or dropped.
    struct Running {
        addr: SocketAddr,
        places: Places,
        stop: oneshot::Sender<()>,
        done: JoinHandle<()>,
    }

    impl Running {
        async fn stop(self) {
            self.stop.send(()).unwrap();
            timeout(TOO_LONG, self.done).await.unwrap().unwrap();
        }
    }

    async fn start(
        router: Router,
        max_connections: usize,
        timeouts: ConnectionTimeouts,
    ) -> Running {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let places = Places::new(NonZeroUsize::new(max_connections).unwrap());
        let (stop, stopped) = oneshot::channel::<()>();
        let done = tokio::spawn({
            let places = places.clone();
            async move {
                let stop_accepting = async {
                    stopped.await.ok();
                };
                serve_connections(listener, router, places, timeouts, stop_accepting).await;
            }
        });
        Running {
            addr,
            places,
            stop,
            done,
        }
    }

    /// More places than any test opens connections.
    const ROOMY: usize = 16;

    /// Times that no test reaches unless it overrides one.
    const PATIENT: ConnectionTimeouts = ConnectionTimeouts {
        header_read: NEVER,
        drain: NEVER,
    };

    fn hello() -> Router {
        Router::new().route("/", get(async || "hello"))
    }

    /// A router whose handler notifies `started` when it runs, and answers
    /// only after a notification on `release`. Returns the router, `started`
    /// and `release`.
    fn gated() -> (Router, Arc<Notify>, Arc<Notify>) {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let handler = {
            let (started, release) = (started.clone(), release.clone());
            move || async move {
                started.notify_one();
                release.notified().await;
                "finished"
            }
        };
        (Router::new().route("/", get(handler)), started, release)
    }

    async fn write_request(stream: &mut TcpStream, connection: &str) {
        let request = format!("GET / HTTP/1.1\r\nHost: test\r\nConnection: {connection}\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
    }

    /// Reads until the server closes the connection.
    async fn read_all(stream: &mut TcpStream) -> String {
        let mut response = String::new();
        timeout(TOO_LONG, stream.read_to_string(&mut response))
            .await
            .expect("the server did not close the connection")
            .unwrap();
        response
    }

    async fn request(addr: SocketAddr) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        write_request(&mut stream, "close").await;
        read_all(&mut stream).await
    }

    /// Waits until the listener counts `expected` open connections. The count
    /// changes in the task of a connection, a moment after the client acts.
    async fn open_becomes(places: &Places, expected: usize) {
        timeout(TOO_LONG, async {
            while places.open() != expected {
                sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{} open, not {expected}", places.open()));
    }

    #[tokio::test]
    async fn a_request_gets_its_response_and_the_handler_sees_the_peer() {
        let router = Router::new().route(
            "/",
            get(async |ConnectInfo(peer): ConnectInfo<SocketAddr>| peer.to_string()),
        );
        let server = start(router, ROOMY, PATIENT).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        let client = stream.local_addr().unwrap().to_string();
        write_request(&mut stream, "close").await;
        let response = read_all(&mut stream).await;
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.ends_with(&client), "{response}");
        server.stop().await;
    }

    #[tokio::test]
    async fn the_places_count_the_open_connections() {
        let server = start(hello(), ROOMY, PATIENT).await;
        assert_eq!(server.places.limit(), ROOMY);
        // The accept loop holds a vacancy while it waits, and that is not an
        // open connection.
        request(server.addr).await;
        open_becomes(&server.places, 0).await;

        let first = TcpStream::connect(server.addr).await.unwrap();
        let second = TcpStream::connect(server.addr).await.unwrap();
        open_becomes(&server.places, 2).await;

        drop(first);
        open_becomes(&server.places, 1).await;
        drop(second);
        open_becomes(&server.places, 0).await;
        server.stop().await;
    }

    #[tokio::test]
    async fn a_connection_over_the_cap_waits_for_a_place() {
        let server = start(hello(), 1, PATIENT).await;
        let holder = TcpStream::connect(server.addr).await.unwrap();

        let mut waiter = TcpStream::connect(server.addr).await.unwrap();
        write_request(&mut waiter, "close").await;
        let mut first_byte = [0];
        let early = timeout(A_MOMENT, waiter.read(&mut first_byte)).await;
        assert!(early.is_err(), "answered while the only place was taken");
        // The waiter is in the queue of the socket, and that is not open.
        assert_eq!(server.places.open(), server.places.limit());

        drop(holder);
        let response = read_all(&mut waiter).await;
        assert!(response.ends_with("hello"), "{response}");
        server.stop().await;
    }

    #[tokio::test]
    async fn the_header_time_closes_a_silent_connection_and_an_idle_one() {
        let timeouts = ConnectionTimeouts {
            header_read: A_MOMENT,
            ..PATIENT
        };
        let server = start(hello(), ROOMY, timeouts).await;
        // `read_all` returns only when the server closes the connection.
        let mut silent = TcpStream::connect(server.addr).await.unwrap();
        assert_eq!(read_all(&mut silent).await, "");

        let mut idle = TcpStream::connect(server.addr).await.unwrap();
        write_request(&mut idle, "keep-alive").await;
        let response = read_all(&mut idle).await;
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        server.stop().await;
    }

    #[tokio::test]
    async fn shutdown_refuses_new_clients_and_finishes_the_request_in_progress() {
        let (router, started, release) = gated();
        let server = start(router, ROOMY, PATIENT).await;
        let addr = server.addr;
        let in_progress = tokio::spawn(request(addr));
        started.notified().await;

        server.stop.send(()).unwrap();
        timeout(TOO_LONG, async {
            while TcpStream::connect(addr).await.is_ok() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the listener still accepts connections");
        assert!(!server.done.is_finished(), "did not wait for the request");

        release.notify_one();
        let response = in_progress.await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.ends_with("finished"), "{response}");
        timeout(TOO_LONG, server.done).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn shutdown_does_not_wait_longer_than_its_limit() {
        let (router, started, _release) = gated();
        let timeouts = ConnectionTimeouts {
            drain: A_MOMENT,
            ..PATIENT
        };
        let server = start(router, ROOMY, timeouts).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        write_request(&mut stream, "close").await;
        started.notified().await;

        // The handler never answers, so only the limit can end the wait.
        server.stop().await;
    }

    #[tokio::test]
    async fn shutdown_does_not_wait_for_a_client_that_sent_nothing() {
        let server = start(hello(), ROOMY, PATIENT).await;
        let _silent = TcpStream::connect(server.addr).await.unwrap();
        // Lets the server accept the connection before the signal.
        request(server.addr).await;

        // Far below the header time and the drain limit of `PATIENT`.
        server.stop().await;
    }
}
