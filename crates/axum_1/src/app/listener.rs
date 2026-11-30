//! Accepts connections and serves a router on them, within fixed limits.
//!
//! Built from stock hyper, hyper-util and tokio parts. It expects a load
//! balancer or proxy in front, which is the place for TLS, limits per client
//! and defence against slow clients.
//!
//! Each connection speaks HTTP/1. HTTP/2 is not supported, and neither are
//! protocol upgrades such as WebSocket.

mod accept;
mod drain;

use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tower::ServiceExt;

use accept::accept;
use drain::Drain;

/// The limits that keep the server inside its resources.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
///
/// let limits = axum_1::Limits {
///     request: Duration::from_secs(2),
///     ..axum_1::Limits::default()
/// };
/// assert!(limits.shutdown > limits.request);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The most connections open at once.
    ///
    /// The excess waits in the queue of the socket. Each connection uses a
    /// file descriptor. The server does not start if the descriptor limit of
    /// the process has no room for them.
    ///
    /// Set this well above the number of connections that the load balancer
    /// keeps open. This cap guards descriptors and memory, so the server must
    /// reach it only when something is wrong. To refuse excess work, use
    /// `requests`, which answers at once.
    pub connections: NonZeroUsize,
    /// The most requests in progress at once, on all connections together.
    ///
    /// A request over this limit gets `503 Service Unavailable` at once and
    /// does not start. The load balancer can then send it to another server.
    ///
    /// Set this to the number of requests that the handlers, and the
    /// resources behind them, can do at once. Without this limit, the only
    /// bound is `connections`, because a connection carries one request at a
    /// time.
    pub requests: NonZeroUsize,
    /// The most connections that wait in the queue of the socket.
    ///
    /// The kernel lowers a larger number to its own maximum. On Linux, that
    /// maximum is `net.core.somaxconn`.
    ///
    /// Keep this small. The server cannot put a deadline on a connection in
    /// the queue. The client sees an open connection, so it sends its request
    /// and waits, and no connect timeout ends the wait. If the client gives
    /// up, its request stays in the queue. The server later does the work for
    /// a client that is gone, and a short spike becomes a long one.
    ///
    /// A short queue refuses the excess, and a refused client can retry on
    /// another server. The cost is that a burst of more new connections than
    /// this, at one instant, sees a few of them refused.
    pub backlog: u32,
    /// The time a client has to send the headers of each request.
    ///
    /// Set this above the idle timeout of the load balancer. If it is lower,
    /// the two can close a connection at the same moment and lose a request.
    ///
    /// The time starts when the connection waits for a request. This is thus
    /// also the longest time that a keep-alive connection stays idle.
    ///
    /// hyper has one timer for idle time and for headers, so a client can
    /// also take this long to send its headers. That is acceptable only
    /// because the load balancer in front sends whole requests.
    pub header_read: Duration,
    /// The time a handler has to answer one request.
    ///
    /// After this time, the client gets `503 Service Unavailable`.
    ///
    /// The time ends when the handler returns its response, so it does not
    /// cover a body that the handler streams. Give a handler that streams a
    /// limit of its own.
    pub request: Duration,
    /// The time between the shutdown signal and the end of accepting.
    ///
    /// In this time, the readiness probe fails and the server works as
    /// before. The load balancer thus stops routing here before the server
    /// refuses a connection.
    ///
    /// Set this above the time that the load balancer needs to stop using
    /// this server. That is longer than the time to see one failed probe.
    /// Count the probe interval times the failure threshold, plus the time
    /// to deregister.
    ///
    /// In the delay, each response tells the load balancer to close
    /// its connection. At the end of the delay, the server closes each
    /// connection that carried no request. If the load balancer sends a
    /// request at that instant, the server loses it.
    pub shutdown_delay: Duration,
    /// The time open connections have to finish after accepting ends.
    ///
    /// Set this above `request`.
    ///
    /// The longest shutdown is `shutdown_delay` plus this plus one second
    /// for the probe listener. Keep that sum below the time that the
    /// orchestrator waits before it kills the process.
    pub shutdown: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: const { NonZeroUsize::new(1000).unwrap() },
            requests: const { NonZeroUsize::new(500).unwrap() },
            backlog: 128,
            header_read: Duration::from_secs(75),
            request: Duration::from_secs(10),
            shutdown_delay: Duration::from_secs(5),
            shutdown: Duration::from_secs(20),
        }
    }
}

/// The connection places of one listener, and a count of those in use.
///
/// A clone is a handle to the same places. The caller keeps one to report how
/// close the listener is to its cap: a server at the cap is full, and a
/// server below it that answers late is slow, and the two need other fixes.
#[derive(Clone, Debug)]
pub(super) struct Places {
    limit: usize,
    free: Arc<Semaphore>,
    open: Arc<AtomicUsize>,
}

impl Places {
    pub(super) fn new(connections: NonZeroUsize) -> Self {
        let limit = connections.get().min(Semaphore::MAX_PERMITS);
        Self {
            limit,
            free: Arc::new(Semaphore::new(limit)),
            open: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The most connections that can be open at once.
    pub(super) fn limit(&self) -> usize {
        self.limit
    }

    /// The connections that are open now.
    ///
    /// This is not `limit` less the free permits. The accept loop takes a
    /// permit before it has a connection, so that number is one too high
    /// whenever the listener is not full.
    pub(super) fn open(&self) -> usize {
        self.open.load(Ordering::Relaxed)
    }

    /// Waits for a free place. The semaphore is never closed, so this
    /// returns `None` only in theory.
    async fn reserve(&self) -> Option<OwnedSemaphorePermit> {
        self.free.clone().acquire_owned().await.ok()
    }

    /// Counts a connection as open for as long as the result lives.
    fn occupy(&self, permit: OwnedSemaphorePermit) -> Place {
        self.open.fetch_add(1, Ordering::Relaxed);
        Place {
            _permit: permit,
            open: self.open.clone(),
        }
    }
}

/// The place of one open connection. Dropping it frees the place, also when
/// the task of the connection panics.
struct Place {
    _permit: OwnedSemaphorePermit,
    open: Arc<AtomicUsize>,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Serves the router until `stop` resolves. `limits.shutdown_delay` is the
/// job of the caller, as part of `stop`. Then stops accepting, lets the
/// requests in progress finish, and returns when every connection is closed
/// or `limits.shutdown` is over, whichever comes first.
///
/// The cap is `places`, not `limits.connections`, so that the caller can keep
/// a handle to the count.
///
/// When `limits.shutdown` ends the wait, the tasks of the connections that
/// are still open are not stopped. They run until their connections end or
/// the runtime is dropped. That is the same thing when the process exits
/// next. A caller that lives on must expect them to hold their sockets and
/// their clones of the router for as long as their clients stay.
///
/// A handler can read the address of the peer with the
/// `ConnectInfo<SocketAddr>` extractor. Behind a load balancer the peer is
/// the balancer, so every request shows the same few addresses. The address
/// of the client is in the header that the balancer adds, such as
/// `X-Forwarded-For`, and a handler that logs or limits per client must read
/// that one.
pub(super) async fn listen(
    listener: TcpListener,
    router: Router,
    limits: &Limits,
    places: Places,
    stop: impl Future<Output = ()>,
) {
    let mut http1 = http1::Builder::new();
    http1
        .timer(TokioTimer::new())
        .header_read_timeout(limits.header_read);
    let drain = Drain::new();

    let accepting = async {
        // A place first, so that the excess waits in the queue of the socket.
        while let Some(permit) = places.reserve().await {
            let (stream, peer) = accept(&listener).await;
            let place = places.occupy(permit);
            // A clone of a router is a clone of an `Arc`.
            let service = router
                .clone()
                .map_request(move |mut request: Request<Incoming>| {
                    // The peer of the socket: the load balancer, not the client.
                    request.extensions_mut().insert(ConnectInfo(peer));
                    request.map(Body::new)
                });
            let connection = drain.track(
                http1.serve_connection(TokioIo::new(stream), TowerToHyperService::new(service)),
            );
            // A task for each connection: one client that is slow to send its
            // request must not hold up the next accept.
            tokio::spawn(async move {
                if let Err(error) = connection.await {
                    tracing::debug!(%peer, %error, "connection ended with an error");
                }
                drop(place);
            });
        }
    };
    tokio::select! {
        () = accepting => {}
        () = stop => {}
    }

    // Closed first, so that new clients are refused and go to another server.
    drop(listener);
    drain.finish_within(limits.shutdown).await;
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};

    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::{Notify, oneshot};
    use tokio::task::JoinHandle;
    use tokio::time::{sleep, timeout};

    use super::*;

    /// Longer than any step of a passing test takes. A test that waits this
    /// long has failed.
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
        /// Sends the stop signal and waits for `listen` to return.
        async fn stop(self) {
            self.stop.send(()).unwrap();
            timeout(TOO_LONG, self.done).await.unwrap().unwrap();
        }
    }

    async fn start(router: Router, limits: Limits) -> Running {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let places = Places::new(limits.connections);
        let (stop, stopped) = oneshot::channel::<()>();
        let done = tokio::spawn({
            let places = places.clone();
            async move {
                let stop = async {
                    stopped.await.ok();
                };
                listen(listener, router, &limits, places, stop).await;
            }
        });
        Running {
            addr,
            places,
            stop,
            done,
        }
    }

    /// Limits that no test reaches unless it overrides one.
    fn roomy() -> Limits {
        Limits {
            connections: NonZeroUsize::new(16).unwrap(),
            requests: NonZeroUsize::new(64).unwrap(),
            backlog: 16,
            header_read: NEVER,
            request: NEVER,
            shutdown_delay: Duration::ZERO,
            shutdown: NEVER,
        }
    }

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
        let server = start(router, roomy()).await;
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
        let server = start(hello(), roomy()).await;
        assert_eq!(server.places.limit(), 16);
        // The accept loop holds a permit while it waits, and that is not an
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
        let limits = Limits {
            connections: NonZeroUsize::MIN,
            ..roomy()
        };
        let server = start(hello(), limits).await;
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
        let limits = Limits {
            header_read: A_MOMENT,
            ..roomy()
        };
        let server = start(hello(), limits).await;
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
        let server = start(router, roomy()).await;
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
        let limits = Limits {
            shutdown: A_MOMENT,
            ..roomy()
        };
        let server = start(router, limits).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        write_request(&mut stream, "close").await;
        started.notified().await;

        // The handler never answers, so only the limit can end the wait.
        server.stop().await;
    }

    #[tokio::test]
    async fn shutdown_does_not_wait_for_a_client_that_sent_nothing() {
        let server = start(hello(), roomy()).await;
        let _silent = TcpStream::connect(server.addr).await.unwrap();
        // Lets the server accept the connection before the signal.
        request(server.addr).await;

        // Far below the header time and the shutdown limit of `roomy`.
        server.stop().await;
    }
}
