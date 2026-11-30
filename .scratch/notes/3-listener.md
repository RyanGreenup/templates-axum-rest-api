# Axum listener MWE

This example replaces `axum::serve` with a bounded accept loop. Replace the
`/` route with the API from note 2.

Port 3000 serves HTTP/1 and HTTP/2. Without TLS, the listener identifies HTTP/2
by its 24-byte preface; it does not support HTTP/1 upgrades. Port 3001 serves
`/livez`, `/readyz`, and `/metrics` separately, so API saturation cannot block
probes and trigger a restart.

The main limits are:

- `connections` protects file descriptors and memory. Excess connections wait
  in the socket queue.
- `requests` rejects excess concurrent requests with 503, so the load balancer
  can route them elsewhere.
- `streams` limits concurrent HTTP/2 requests per connection.
- `backlog` limits the socket queue; `header_read` limits slow headers and idle
  HTTP/1 connections; HTTP/2 pings detect missing peers.
- `request` limits handler time. `shutdown_delay` gives the balancer time to
  stop routing, and `shutdown` bounds the connection drain.

## Limitations

- **Proxy required.** There is no TLS or per-client limit. A client that does
  not read a response can hold a connection indefinitely. `ConnectInfo` contains
  the proxy address; the client address is in `X-Forwarded-For`.
- **HTTP/2 requires prior knowledge.** Use a load balancer or
  `curl --http2-prior-knowledge`. WebSockets require `.with_upgrades()` and
  would fall outside the connection cap and shutdown.
- **Idle HTTP/2 connections stay open** while peers answer pings. Set
  `connections` above the balancer's connection pool size.
- **The socket queue has no deadline.** A client can connect, send a request,
  and give up while the server still processes it later. Keep `backlog` short
  and configure the balancer's response timeout.
- **One timer covers slow headers and idle HTTP/1 connections.** Set
  `header_read` above the balancer's idle timeout. The first request can use
  this time twice: once for protocol detection and once for headers.
- **Streamed bodies have no timeout.** `request` ends when the handler returns
  a response, not when the body finishes.
- **Protect the probe port.** Anyone who can reach it can read metrics or fill
  its 32 connection slots. Restrict access to the orchestrator and scraper.
- **Shutdown can lose an HTTP/1 request.** During the delay, responses carry
  `Connection: close`, but an idle connection can receive a request as the
  server closes it. HTTP/2 uses `GOAWAY` to identify accepted requests.
- **Shutdown can take 26 seconds with defaults:** `shutdown_delay` plus
  `shutdown` plus one second for probes. After the drain timeout, open
  connection tasks remain until they finish or the runtime exits.
- **Addresses and limits are hardcoded.** Set `requests` to handler capacity,
  `header_read` to the balancer's idle timeout, and `shutdown_delay` to its
  probe interval times failure threshold plus deregistration time. Keep
  `connections` below `ulimit -n`; the server does not check it.
- **Timeout and panic responses are not JSON.** To return the `ApiError` from
  note 2, use `tower::timeout` with `axum::error_handling::HandleErrorLayer`
  and `CatchPanicLayer::custom`.
- **HTTP/2 adds complexity.** If the balancer uses HTTP/1, remove protocol
  detection, the HTTP/2 builder, pings, and `streams`. A partial HTTP/2 preface
  otherwise wakes `sniff` every 10 ms until `header_read` expires.
- **The example is not load tested.** Its tests cover limits, not sustained
  traffic or high connection rates.

````rust
//! An HTTP/1 and HTTP/2 listener for a server behind a load balancer.
//! This single-file example uses axum 0.8 and hyper 1.
//!
//! ```toml
//! [dependencies]
//! axum = "0.8"
//! hyper = { version = "1", features = ["http1", "http2", "server"] }
//! hyper-util = { version = "0.1", features = ["http1", "http2", "server-graceful", "service", "tokio"] }
//! tokio = { version = "1", features = ["macros", "net", "rt-multi-thread", "signal", "sync", "time"] }
//! tower = { version = "0.5", features = ["limit", "load-shed", "util"] }
//! tower-http = { version = "0.7", features = ["catch-panic", "timeout"] }
//! tracing = "0.1"
//! tracing-subscriber = "0.3"
//!
//! [dev-dependencies]
//! hyper = { version = "1", features = ["client"] }
//! tokio = { version = "1", features = ["io-util"] }
//! ```
//!
//! ```sh
//! curl -i localhost:3000/
//! curl -i --http2-prior-knowledge localhost:3000/
//! curl -i localhost:3001/readyz
//! curl localhost:3001/metrics
//! kill -TERM <pid>    # /readyz gives 503 for 5 seconds, then port 3000 closes
//! ```

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::error_handling::HandleErrorLayer;
use axum::extract::State;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{HeaderValue, StatusCode, Version, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::get;
use axum::{BoxError, Router};
use hyper::Request;
use hyper::body::Incoming;
use hyper::server::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::graceful::{GracefulShutdown, Watcher};
use hyper_util::service::TowerToHyperService;
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::signal;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};
use tokio::time::{sleep, timeout};
use tower::limit::GlobalConcurrencyLimitLayer;
use tower::{ServiceBuilder, ServiceExt};
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::timeout::TimeoutLayer;

// ---------------------------------------------------------------------------
// Limits. `axum::serve` accepts every connection and waits indefinitely for
// headers and shutdown.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Limits {
    /// Maximum concurrent connections. Others wait in the socket queue.
    /// Each connection uses a file descriptor, so keep this below `ulimit -n`.
    ///
    /// This cap protects file descriptors and memory. Use `requests` to reject
    /// excess work immediately. Set this well above the maximum number of
    /// connections that the load balancer keeps open.
    connections: usize,
    /// Maximum concurrent requests across all connections. Excess requests
    /// receive a 503 immediately without starting, so the balancer can send
    /// them to another server. Set this to the concurrent capacity of the
    /// handlers and their resources. Without it, `connections` times `streams`
    /// is the only bound.
    requests: usize,
    /// Maximum concurrent requests on one HTTP/2 connection.
    streams: u32,
    /// Socket queue size. The kernel lowers it to `net.core.somaxconn`.
    ///
    /// Keep this small. The server cannot set a deadline on a queued
    /// connection. The client sees an open connection, sends its request, and
    /// waits without a connect timeout. If the client gives up, the request
    /// stays queued and the server later works on it after the client leaves.
    /// A deep queue can turn a short spike into a long one. A short queue
    /// refuses excess connections.
    backlog: u32,
    /// Time allowed for a client's first bytes and each HTTP/1 request's
    /// headers. For HTTP/1, hyper starts the timer while waiting for a request,
    /// so it also limits idle keep-alive time. Set it above the load balancer's
    /// idle timeout. Otherwise, both ends can close a connection at once and
    /// lose a request. After its first bytes, an HTTP/2 connection has no idle
    /// limit and stays open while its peer answers pings.
    ///
    /// hyper uses one timer for both jobs, so a client can take this long to
    /// send headers. The first request gets the time twice: once in `sniff`
    /// for the first bytes and once in hyper for the headers. Both are
    /// acceptable only because the load balancer sends whole requests.
    header_read: Duration,
    /// Time allowed for a handler to answer one request. The limit ends when
    /// the handler returns its response and does not cover a streamed body.
    request: Duration,
    /// Time the readiness probe fails before the server stops accepting.
    ///
    /// Set this above the time the balancer needs to stop using the server:
    /// the probe interval times the failure threshold, plus deregistration
    /// time. This exceeds the time to see one failed probe. During the delay,
    /// each HTTP/1 response tells the balancer to close its connection. If a
    /// connection carries no request during the delay, the server closes it
    /// at the end. A request sent at that instant is lost.
    shutdown_delay: Duration,
    /// Time open connections have to finish after the server stops accepting.
    /// Set this above `request`. The longest shutdown is `shutdown_delay` plus
    /// this value plus `PROBE_SHUTDOWN`. Keep that sum below the time the
    /// orchestrator waits before killing the process (Kubernetes:
    /// `terminationGracePeriodSeconds`, 30 seconds by default).
    shutdown: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: 1000,
            requests: 500,
            streams: 100,
            backlog: 128,
            header_read: Duration::from_secs(75),
            request: Duration::from_secs(10),
            shutdown_delay: Duration::from_secs(5),
            shutdown: Duration::from_secs(20),
        }
    }
}

// ---------------------------------------------------------------------------
// Places. Each listener has a cap and a count to distinguish a full server
// from a slow one.
// ---------------------------------------------------------------------------

/// A clone is a handle to the same places.
#[derive(Clone)]
struct Places {
    limit: usize,
    free: Arc<Semaphore>,
    open: Arc<AtomicUsize>,
}

impl Places {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            free: Arc::new(Semaphore::new(limit)),
            open: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Returns the number of open connections.
    ///
    /// This is not `limit - free.available_permits()`. The accept loop takes
    /// a permit before accepting a connection, so that calculation is one too
    /// high whenever the listener is not full.
    fn open(&self) -> usize {
        self.open.load(Ordering::Relaxed)
    }

    /// Counts a connection as open until the returned value is dropped.
    fn occupy(&self, permit: OwnedSemaphorePermit) -> Place {
        self.open.fetch_add(1, Ordering::Relaxed);
        Place {
            _permit: permit,
            open: self.open.clone(),
        }
    }
}

/// Holds one open connection's slot. Dropping it frees the slot, even if the
/// connection task panics.
struct Place {
    _permit: OwnedSemaphorePermit,
    open: Arc<AtomicUsize>,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.open.fetch_sub(1, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Routers. Each listener has a router. Router layers limit requests, and the
// listener limits connections.
// ---------------------------------------------------------------------------

fn api(ready: Ready, limits: &Limits) -> Router {
    protect(
        Router::new().route("/", get(async || "hello")),
        ready,
        limits,
    )
}

/// Applies request protection to every route. The first layer is outermost.
fn protect(routes: Router, ready: Ready, limits: &Limits) -> Router {
    routes.layer(
        ServiceBuilder::new()
            // A panic becomes a 500. No effect with `panic = "abort"`.
            .layer(CatchPanicLayer::new())
            .layer(middleware::from_fn_with_state(ready, close_when_draining))
            // A router cannot return errors, but the next two layers can.
            // The only error is shed load.
            .layer(HandleErrorLayer::new(async |_: BoxError| {
                (StatusCode::SERVICE_UNAVAILABLE, "server is at capacity")
            }))
            // The limit alone makes excess requests wait for a free slot.
            // `load_shed` returns a 503 immediately instead, so the balancer
            // can retry on another server rather than accept work too late.
            .load_shed()
            // "Global" counts requests across the whole router. The layer
            // without that word counts each route separately because a
            // router applies the layer to each route.
            .layer(GlobalConcurrencyLimitLayer::new(limits.requests))
            // The innermost timeout frees the slot if a handler stalls.
            // Use 503, not 504 or 408: this server is not a gateway, and
            // the client did not cause the delay.
            .layer(TimeoutLayer::with_status_code(
                StatusCode::SERVICE_UNAVAILABLE,
                limits.request,
            )),
    )
}

/// Indicates whether the server accepts new traffic. Clones share the flag.
type Ready = Arc<AtomicBool>;

/// Tells the client to close HTTP/1 connections after readiness is withdrawn.
///
/// At shutdown, the server closes idle connections. If the balancer sends a
/// request on one at that moment, the request resets. A balancer does not
/// retry a request that is unsafe to repeat, such as a `POST`. This header
/// lets the balancer close the connection after a response, when no request
/// can be in flight.
///
/// HTTP/2 forbids the header and does not need it. The server closes the
/// connection with a `GOAWAY` frame naming the last request it accepted.
async fn close_when_draining(
    State(ready): State<Ready>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let http1 = request.version() < Version::HTTP_2;
    let mut response = next.run(request).await;
    // Read after the handler so requests already in progress also close
    // their connections when readiness is withdrawn.
    if http1 && !ready.load(Ordering::Relaxed) {
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

/// Keeps probes separate from the API listener. Otherwise, probes can wait
/// behind the API cap and fail when the server is busy. The orchestrator can
/// then restart a healthy process, shifting its load to the remaining servers
/// until they fill in turn.
fn probes(ready: Ready, places: Places) -> Router {
    Router::new()
        .route("/livez", get(async || "ok"))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics))
        .with_state((ready, places))
}

/// A failed `/livez` probe calls for a restart. A failed `/readyz` probe
/// stops routing without a restart. Separate probes let the server drain
/// before shutdown without triggering a restart.
async fn readyz(State((ready, _)): State<(Ready, Places)>) -> (StatusCode, &'static str) {
    if ready.load(Ordering::Relaxed) {
        (StatusCode::OK, "ready")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "shutting down")
    }
}

/// Reports two gauges in Prometheus text format. If `open` stays at `limit`,
/// the cap is the bottleneck. If requests are slow and `open` is far below
/// `limit`, the handlers are the bottleneck.
async fn metrics(State((_, places)): State<(Ready, Places)>) -> String {
    format!(
        "# TYPE connections_open gauge\nconnections_open {}\n\
         # TYPE connections_limit gauge\nconnections_limit {}\n",
        places.open(),
        places.limit,
    )
}

// ---------------------------------------------------------------------------
// Protocols. Without TLS, there is no negotiation (ALPN), so the first bytes
// identify the protocol.
// ---------------------------------------------------------------------------

/// The preface that starts every HTTP/2 connection. No HTTP/1 request starts
/// with it because clients cannot send the `PRI` method. A load balancer
/// sends it when its backend protocol is HTTP/2 ("prior knowledge", also
/// named h2c).
const HTTP2_PREFACE: &[u8; 24] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protocol {
    Http1,
    Http2,
}

/// Reads the first bytes and returns the protocol, or `None` if the client
/// closes the connection first.
///
/// `peek` leaves the bytes in the socket for hyper. hyper-util's
/// `auto::Builder` does the same job without a time limit. The caller can
/// wrap this function in a `timeout`.
///
/// This function has no time limit of its own. If a client sends part of
/// the preface and stops, the loop wakes every 10 ms until the caller stops it.
async fn sniff(stream: &TcpStream) -> io::Result<Option<Protocol>> {
    let mut seen = [0; HTTP2_PREFACE.len()];
    loop {
        let count = stream.peek(&mut seen).await?;
        if count == 0 {
            return Ok(None);
        }
        if seen[..count] != HTTP2_PREFACE[..count] {
            return Ok(Some(Protocol::Http1));
        }
        if count == HTTP2_PREFACE.len() {
            return Ok(Some(Protocol::Http2));
        }
        // `peek` returns immediately while bytes wait. Pause to prevent the
        // loop from spinning until the rest of the preface arrives. The
        // preface fits in one packet, so a normal client never reaches this.
        sleep(Duration::from_millis(10)).await;
    }
}

/// Configured hyper servers for both protocols, shared by all connections.
struct Servers {
    first_bytes: Duration,
    http1: http1::Builder,
    http2: http2::Builder<TokioExecutor>,
}

impl Servers {
    fn new(limits: &Limits) -> Self {
        // hyper has no timer of its own. Without one, a timeout panics.
        let mut http1 = http1::Builder::new();
        http1
            .timer(TokioTimer::new())
            .header_read_timeout(limits.header_read);
        // Keep hyper's other defaults, including the 16 KB request header
        // limit and the limit on client-reset streams that defends against
        // the "rapid reset" attack.
        let mut http2 = http2::Builder::new(TokioExecutor::new());
        http2
            .timer(TokioTimer::new())
            .max_concurrent_streams(limits.streams)
            // HTTP/2 stays open when idle, so pings detect a missing peer.
            // HTTP/1 closes idle connections and does not need pings.
            .keep_alive_interval(Duration::from_secs(20))
            .keep_alive_timeout(Duration::from_secs(10));
        Self {
            first_bytes: limits.header_read,
            http1,
            http2,
        }
    }
}

/// An accepted connection and its two shutdown signals. `stopping` ends the
/// wait for the first bytes, and `watcher` ends the hyper connection.
struct Connection {
    stream: TcpStream,
    peer: SocketAddr,
    watcher: Watcher,
    stopping: watch::Receiver<()>,
}

impl Connection {
    /// Serves the connection using the protocol identified by its first bytes.
    async fn serve(self, servers: &Servers, router: Router) -> Result<(), BoxError> {
        let Self {
            stream,
            peer,
            watcher,
            mut stopping,
        } = self;
        // A client can close or stay silent before sending bytes without an
        // error. Load balancers open connections ahead of use.
        let protocol = tokio::select! {
            sniffed = timeout(servers.first_bytes, sniff(&stream)) => match sniffed {
                Ok(Ok(Some(protocol))) => protocol,
                Ok(Ok(None)) | Err(_) => return Ok(()),
                Ok(Err(error)) => return Err(error.into()),
            },
            _ = stopping.changed() => return Ok(()),
        };

        // hyper provides `Request<Incoming>`, but the router takes
        // `Request<Body>`. The closure converts it and adds the peer address
        // for `ConnectInfo<SocketAddr>`. Behind a load balancer, the peer is
        // always the balancer. A handler that logs or limits by client must
        // read the `X-Forwarded-For` header added by the balancer.
        let service =
            TowerToHyperService::new(router.map_request(move |mut request: Request<Incoming>| {
                request.extensions_mut().insert(ConnectInfo(peer));
                request.map(Body::new)
            }));
        let io = TokioIo::new(stream);
        // Register the connection for graceful shutdown.
        match protocol {
            Protocol::Http1 => {
                let connection = servers.http1.serve_connection(io, service);
                watcher.watch(connection).await?;
            }
            Protocol::Http2 => {
                let connection = servers.http2.serve_connection(io, service);
                watcher.watch(connection).await?;
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Listener. The accept loop uses hyper, hyper-util, and tokio.
// ---------------------------------------------------------------------------

/// Serves the router until `stop` resolves, then stops accepting and lets
/// active requests finish. Returns when all connections close or
/// `limits.shutdown` expires, whichever comes first.
///
/// The cap comes from `places`, not `limits.connections`, so the caller can
/// retain a handle to the count.
///
/// If `limits.shutdown` expires, tasks for open connections continue until
/// their connections end or the runtime is dropped. When `main` returns
/// next, it drops the runtime. A caller that continues running must expect
/// those tasks to retain their sockets and router clones while clients remain.
async fn listen(
    listener: TcpListener,
    router: Router,
    limits: &Limits,
    places: Places,
    stop: impl Future<Output = ()>,
) {
    let servers = Arc::new(Servers::new(limits));
    let graceful = GracefulShutdown::new();
    let (stopping, _) = watch::channel(());

    let accepting = async {
        // Acquire a slot before accepting. When all slots are taken, new
        // connections wait in the socket queue and the load balancer sees a
        // slow connection instead of an error.
        while let Ok(permit) = places.free.clone().acquire_owned().await {
            let (stream, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(error) => {
                    // These three errors concern a client that left the
                    // queue. Other errors concern this process, most often
                    // because it ran out of file descriptors. Retrying
                    // without a pause would spin on the same error.
                    if !matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::ConnectionRefused
                            | io::ErrorKind::ConnectionReset
                    ) {
                        tracing::error!(%error, "accept failed");
                        sleep(Duration::from_secs(1)).await;
                    }
                    continue;
                }
            };
            // Responses are small and written at once, so Nagle's algorithm
            // only adds latency.
            stream.set_nodelay(true).ok();
            let place = places.occupy(permit);

            let connection = Connection {
                stream,
                peer,
                watcher: graceful.watcher(),
                stopping: stopping.subscribe(),
            };
            let servers = servers.clone();
            // `router.clone()` is cheap because a router contains an `Arc`.
            let router = router.clone();
            // Read the first bytes in the task so a slow client cannot
            // block the next accept.
            tokio::spawn(async move {
                if let Err(error) = connection.serve(&servers, router).await {
                    tracing::debug!(%peer, %error, "connection ended with an error");
                }
                // Free the slot only after the connection closes.
                drop(place);
            });
        }
    };
    tokio::select! {
        () = accepting => {}
        () = stop => {}
    }

    // Close first so new clients are refused and go to another server.
    drop(listener);
    // End connections that still wait for their first bytes.
    stopping.send_replace(());
    // Tell watched connections to finish their requests and close. `shutdown`
    // resolves when the last connection closes.
    tokio::select! {
        () = graceful.shutdown() => tracing::info!("all connections closed"),
        () = sleep(limits.shutdown) => tracing::warn!("shutdown timed out with connections open"),
    }
}

/// Binds like `TcpListener::bind`, but uses `backlog` instead of its fixed
/// queue size of 1024.
fn bind(addr: SocketAddr, backlog: u32) -> io::Result<TcpListener> {
    let socket = if addr.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    // Let a restarted server bind while old connections remain in TIME_WAIT.
    // `TcpListener::bind` also sets this option.
    #[cfg(not(windows))]
    socket.set_reuseaddr(true)?;
    socket.bind(addr)?;
    socket.listen(backlog)
}

// ---------------------------------------------------------------------------
// Server. Shutdown has four steps: fail readiness, stop accepting, drain,
// and close the probe listener.
// ---------------------------------------------------------------------------

/// Maximum concurrent probe connections. Probes and scrapes use them briefly,
/// so a few are enough.
const PROBE_CONNECTIONS: usize = 32;

/// Time the probe listener waits for connections at shutdown. Probes answer
/// quickly, so using `limits.shutdown` would add its full duration to the
/// longest shutdown a second time.
const PROBE_SHUTDOWN: Duration = Duration::from_secs(1);

/// Runs the server until `signal` resolves, then shuts it down.
async fn serve(
    api_listener: TcpListener,
    probe_listener: TcpListener,
    limits: Limits,
    signal: impl Future<Output = ()>,
) {
    let ready = Ready::new(AtomicBool::new(true));
    let places = Places::new(limits.connections);
    let probe_router = probes(ready.clone(), places.clone());

    let stop = async {
        signal.await;
        // Step 1. Keep serving the API while the load balancer detects the
        // failed probe and stops routing here. Without the delay, step 2
        // refuses clients the balancer still sends. `close_when_draining`
        // adds its header from this point.
        ready.store(false, Ordering::Relaxed);
        tracing::info!("readiness withdrawn");
        sleep(limits.shutdown_delay).await;
    };
    let (api_closed, api_is_closed) = oneshot::channel::<()>();
    let serve_api = async {
        // Steps 2 and 3 occur at the end of `listen`.
        let router = api(ready.clone(), &limits);
        listen(api_listener, router, &limits, places, stop).await;
        drop(api_closed);
    };

    // Use a small cap and short shutdown wait, but keep the other API times.
    let probe_limits = Limits {
        connections: PROBE_CONNECTIONS,
        shutdown: PROBE_SHUTDOWN,
        ..limits
    };
    let serve_probes = listen(
        probe_listener,
        probe_router,
        &probe_limits,
        Places::new(PROBE_CONNECTIONS),
        // Step 4. Answer probes until the API drains, so the orchestrator
        // sees a live server that is not ready. The receiver resolves when
        // the sender is dropped.
        async {
            api_is_closed.await.ok();
        },
    );
    tokio::join!(serve_api, serve_probes);
}

/// Resolves on Ctrl+C or, on Unix, `SIGTERM` from `docker stop` or Kubernetes.
/// A handler that cannot be installed never resolves.
async fn shutdown_signal() {
    let interrupt = async {
        if signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
    tracing::info!("shutdown signal received");
}

#[tokio::main]
async fn main() -> io::Result<()> {
    tracing_subscriber::fmt().with_writer(io::stderr).init();

    let limits = Limits::default();
    let api = bind(SocketAddr::from(([127, 0, 0, 1], 3000)), limits.backlog)?;
    // The load balancer must not route clients to this port.
    let probes = bind(SocketAddr::from(([127, 0, 0, 1], 3001)), 64)?;
    tracing::info!("listening on http://{}", api.local_addr()?);
    tracing::info!("probes on http://{}", probes.local_addr()?);

    serve(api, probes, limits, shutdown_signal()).await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests. Use real sockets on port 0 to test the listener.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use axum::http::HeaderMap;
    use hyper::client::conn::http2::SendRequest;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Notify;
    use tokio::task::JoinHandle;

    use super::*;

    /// Time for an expected response. Tests use it only to assert that an
    /// event does not occur, so a slow machine cannot cause a failure.
    const A_MOMENT: Duration = Duration::from_millis(100);

    /// Longer than any step in a passing test.
    const TOO_LONG: Duration = Duration::from_secs(10);

    /// A limit no test must reach. It exceeds `TOO_LONG`, so a test that
    /// waits for it fails at `TOO_LONG` first.
    const NEVER: Duration = Duration::from_mins(10);

    const ANY_PORT: ([u8; 4], u16) = ([127, 0, 0, 1], 0);

    /// A server in a task. Send on `stop` to shut it down.
    struct Running {
        api: SocketAddr,
        probes: SocketAddr,
        stop: oneshot::Sender<()>,
        done: JoinHandle<()>,
    }

    /// Starts `serve` on two free ports.
    fn start(limits: Limits) -> Running {
        let api = bind(ANY_PORT.into(), limits.backlog).unwrap();
        let probes = bind(ANY_PORT.into(), 64).unwrap();
        let (api_addr, probe_addr) = (api.local_addr().unwrap(), probes.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel::<()>();
        let done = tokio::spawn(serve(api, probes, limits, async {
            stopped.await.ok();
        }));
        Running {
            api: api_addr,
            probes: probe_addr,
            stop,
            done,
        }
    }

    /// Creates a router whose handler signals the first `Notify` when it
    /// starts, then waits for the second.
    fn held() -> (Router, Arc<Notify>, Arc<Notify>) {
        let (started, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let router = Router::new()
            .route(
                "/",
                // Use the full path because `get` names the test client here.
                axum::routing::get(
                    async |State((started, release)): State<(Arc<Notify>, Arc<Notify>)>| {
                        started.notify_one();
                        release.notified().await;
                        "finished"
                    },
                ),
            )
            .with_state((started.clone(), release.clone()));
        (router, started, release)
    }

    /// Starts `listen` alone with the router from `held`.
    fn start_held(limits: Limits) -> (Running, Arc<Notify>, Arc<Notify>) {
        let (router, started, release) = held();
        let listener = bind(ANY_PORT.into(), limits.backlog).unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let done = tokio::spawn(async move {
            let places = Places::new(limits.connections);
            let stop = async {
                stopped.await.ok();
            };
            listen(listener, router, &limits, places, stop).await;
        });
        let running = Running {
            api: addr,
            probes: addr,
            stop,
            done,
        };
        (running, started, release)
    }

    async fn write_request(stream: &mut TcpStream, path: &str, connection: &str) {
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: {connection}\r\n\r\n");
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

    /// Sends one request or returns the connection error.
    async fn get(addr: SocketAddr, path: &str) -> io::Result<String> {
        let mut stream = TcpStream::connect(addr).await?;
        write_request(&mut stream, path, "close").await;
        Ok(read_all(&mut stream).await)
    }

    /// Sends `GET /` directly to a router using `version`, without a socket.
    async fn call(router: &Router, version: Version) -> (StatusCode, HeaderMap, String) {
        let request = Request::get("/")
            .version(version)
            .body(Body::empty())
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        (parts.status, parts.headers, text)
    }

    fn ready() -> Ready {
        Ready::new(AtomicBool::new(true))
    }

    // --- The connection cap and the probe listener -------------------------

    #[tokio::test]
    async fn a_connection_over_the_cap_waits_for_a_place() {
        let server = start(Limits {
            connections: 1,
            ..Limits::default()
        });
        // Hold the only slot without sending data.
        let holder = TcpStream::connect(server.api).await.unwrap();

        // The kernel completes this connection and puts it in the socket queue.
        let mut waiter = TcpStream::connect(server.api).await.unwrap();
        write_request(&mut waiter, "/", "close").await;
        let mut first_byte = [0];
        let early = timeout(A_MOMENT, waiter.read(&mut first_byte)).await;
        assert!(early.is_err(), "answered while the only place was taken");

        drop(holder);
        assert!(read_all(&mut waiter).await.ends_with("hello"));
    }

    /// Shows why probes use a separate listener.
    #[tokio::test]
    async fn the_probes_answer_while_the_api_listener_is_full() {
        let server = start(Limits {
            connections: 1,
            ..Limits::default()
        });
        let _holder = TcpStream::connect(server.api).await.unwrap();

        // The accept loop updates the count shortly after the connection.
        let metrics = timeout(TOO_LONG, async {
            loop {
                let metrics = get(server.probes, "/metrics").await.unwrap();
                if metrics.contains("\nconnections_open 1\n") {
                    break metrics;
                }
            }
        })
        .await
        .expect("the metrics never showed a full listener");
        assert!(metrics.ends_with("\nconnections_limit 1\n"), "{metrics}");

        let api = timeout(A_MOMENT, get(server.api, "/")).await;
        assert!(api.is_err(), "the API answered over its cap");
        assert!(get(server.probes, "/livez").await.unwrap().ends_with("ok"));
        assert!(
            get(server.probes, "/readyz")
                .await
                .unwrap()
                .ends_with("ready")
        );
    }

    #[tokio::test]
    async fn an_idle_keep_alive_connection_is_closed_after_the_header_time() {
        let server = start(Limits {
            header_read: A_MOMENT,
            ..Limits::default()
        });
        let mut stream = TcpStream::connect(server.api).await.unwrap();
        write_request(&mut stream, "/", "keep-alive").await;
        // The client asked to keep the connection open. `read_all` returns
        // only after the header timer closes it.
        assert!(read_all(&mut stream).await.starts_with("HTTP/1.1 200 OK"));
    }

    // --- The limits for one request ----------------------------------------

    #[tokio::test]
    async fn a_request_over_the_limit_is_refused_at_once() {
        let (inner, started, release) = held();
        let limits = Limits {
            requests: 1,
            ..Limits::default()
        };
        let router = protect(inner, ready(), &limits);
        let in_progress = tokio::spawn({
            let router = router.clone();
            async move { call(&router, Version::HTTP_11).await }
        });
        started.notified().await;

        // The request does not wait for a slot.
        let (status, _, body) = call(&router, Version::HTTP_11).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body, "server is at capacity");

        release.notify_one();
        assert_eq!(in_progress.await.unwrap().2, "finished");
    }

    #[tokio::test]
    async fn a_handler_that_hangs_is_cut_off_and_gives_its_slot_back() {
        let limits = Limits {
            request: Duration::from_millis(10),
            requests: 1,
            ..Limits::default()
        };
        let stuck = Router::new().route("/", axum::routing::get(std::future::pending::<()>));
        let router = protect(stuck, ready(), &limits);
        for _ in 0..2 {
            // The second call also times out instead of returning "at capacity".
            let (status, _, body) = call(&router, Version::HTTP_11).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body, "");
        }
    }

    #[tokio::test]
    async fn a_panic_is_a_500_and_the_router_carries_on() {
        async fn panics() {
            panic!("deliberate panic in a test");
        }
        let inner = Router::new().route("/", axum::routing::get(panics));
        let router = protect(inner, ready(), &Limits::default());
        for _ in 0..2 {
            let (status, _, _) = call(&router, Version::HTTP_11).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        }
    }

    // --- The two protocols -------------------------------------------------

    /// Opens HTTP/2 like a load balancer without TLS: with the preface and
    /// without an HTTP/1 upgrade.
    async fn http2_client(addr: SocketAddr) -> SendRequest<Body> {
        let stream = TcpStream::connect(addr).await.unwrap();
        let (sender, connection) = hyper::client::conn::http2::handshake::<_, _, Body>(
            TokioExecutor::new(),
            TokioIo::new(stream),
        )
        .await
        .unwrap();
        tokio::spawn(connection);
        sender
    }

    async fn http2_get(mut sender: SendRequest<Body>) -> (Version, String) {
        let request = Request::get("http://test/").body(Body::empty()).unwrap();
        let response = timeout(TOO_LONG, sender.send_request(request))
            .await
            .expect("no response")
            .unwrap();
        let version = response.version();
        let body = axum::body::to_bytes(Body::new(response.into_body()), usize::MAX)
            .await
            .unwrap();
        (version, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn one_listener_serves_both_protocols() {
        let server = start(Limits::default());
        let over_http1 = get(server.api, "/").await.unwrap();
        assert!(over_http1.starts_with("HTTP/1.1 200 OK"), "{over_http1}");
        assert_eq!(
            http2_get(http2_client(server.api).await).await,
            (Version::HTTP_2, "hello".to_owned())
        );
    }

    #[tokio::test]
    async fn an_http2_request_over_the_stream_limit_waits() {
        let (server, started, release) = start_held(Limits {
            streams: 1,
            ..Limits::default()
        });
        let sender = http2_client(server.api).await;
        let first = tokio::spawn(http2_get(sender.clone()));
        started.notified().await;

        let mut second = tokio::spawn(http2_get(sender));
        let early = timeout(A_MOMENT, &mut second).await;
        assert!(early.is_err(), "answered over the stream limit");

        release.notify_one();
        assert_eq!(first.await.unwrap().1, "finished");
        // The second request reaches the handler only after the first ends.
        release.notify_one();
        assert_eq!(second.await.unwrap().1, "finished");
    }

    #[tokio::test]
    async fn sniff_tells_the_protocols_apart() {
        async fn sniffed(first_bytes: &[u8]) -> Option<Protocol> {
            let listener = bind(ANY_PORT.into(), 1).unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (server, _) = listener.accept().await.unwrap();
            client.write_all(first_bytes).await.unwrap();
            client.shutdown().await.unwrap();
            sniff(&server).await.unwrap()
        }

        assert_eq!(sniffed(HTTP2_PREFACE).await, Some(Protocol::Http2));
        assert_eq!(sniffed(b"GET / HTTP/1.1\r\n").await, Some(Protocol::Http1));
        // This request for `ost` starts like the preface.
        assert_eq!(
            sniffed(b"POST /ost HTTP/1.1\r\n").await,
            Some(Protocol::Http1)
        );
        assert_eq!(sniffed(b"").await, None);
    }

    /// Tests the hand-written protocol detection loop.
    #[tokio::test]
    async fn sniff_waits_for_the_rest_of_a_partial_preface() {
        /// Sends `first`, lets `sniff` inspect it more than once, then sends
        /// `rest` and returns the detected protocol.
        async fn sniffed_in_two_parts(first: &[u8], rest: &[u8]) -> Option<Protocol> {
            let listener = bind(ANY_PORT.into(), 1).unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (server, _) = listener.accept().await.unwrap();
            client.write_all(first).await.unwrap();
            let sniffing = tokio::spawn(async move { sniff(&server).await });

            sleep(A_MOMENT).await;
            assert!(!sniffing.is_finished(), "decided on a part of the preface");
            client.write_all(rest).await.unwrap();
            timeout(TOO_LONG, sniffing).await.unwrap().unwrap().unwrap()
        }

        let (first, rest) = HTTP2_PREFACE.split_at(1);
        assert_eq!(
            sniffed_in_two_parts(first, rest).await,
            Some(Protocol::Http2)
        );
        let (first, rest) = HTTP2_PREFACE.split_at(23);
        assert_eq!(
            sniffed_in_two_parts(first, rest).await,
            Some(Protocol::Http2)
        );
        // Send the first byte of a method starting with `P` separately.
        assert_eq!(
            sniffed_in_two_parts(b"P", b"UT / HTTP/1.1\r\n").await,
            Some(Protocol::Http1)
        );
    }

    // --- The shutdown ------------------------------------------------------

    #[tokio::test]
    async fn the_delay_fails_the_readiness_probe_and_still_serves_clients() {
        let server = start(Limits {
            // The test ends during the delay even on a slow machine. The
            // next test uses a zero delay to test closing the ports.
            shutdown_delay: NEVER,
            ..Limits::default()
        });
        assert!(
            get(server.probes, "/readyz")
                .await
                .unwrap()
                .ends_with("ready")
        );

        server.stop.send(()).unwrap();
        // The first probes can report ready before the signal arrives.
        let not_ready = timeout(TOO_LONG, async {
            loop {
                let response = get(server.probes, "/readyz").await.unwrap();
                if !response.ends_with("ready") {
                    break response;
                }
            }
        })
        .await
        .unwrap();
        assert!(not_ready.starts_with("HTTP/1.1 503"), "{not_ready}");
        // The server is live and still serves the API even when not ready.
        assert!(get(server.probes, "/livez").await.unwrap().ends_with("ok"));
        let api = get(server.api, "/").await.expect("refused in the delay");
        assert!(api.ends_with("hello"), "{api}");
        assert!(!server.done.is_finished());
    }

    #[tokio::test]
    async fn shutdown_closes_both_ports_and_does_not_wait_for_a_silent_client() {
        let server = start(Limits {
            shutdown_delay: Duration::ZERO,
            ..Limits::default()
        });
        let _silent = TcpStream::connect(server.api).await.unwrap();
        // Let the server accept the silent connection before the signal.
        get(server.api, "/").await.unwrap();

        server.stop.send(()).unwrap();
        // This is below the 75-second `header_read` and 20-second `shutdown`.
        timeout(TOO_LONG, server.done)
            .await
            .expect("waited for the silent client")
            .unwrap();
        assert!(get(server.api, "/").await.is_err(), "API still open");
        assert!(
            get(server.probes, "/livez").await.is_err(),
            "probes still open"
        );
    }

    #[tokio::test]
    async fn responses_close_http1_connections_once_readiness_is_withdrawn() {
        let ready = ready();
        let router = api(ready.clone(), &Limits::default());
        let (_, headers, _) = call(&router, Version::HTTP_11).await;
        assert!(!headers.contains_key(header::CONNECTION));

        ready.store(false, Ordering::Relaxed);
        let (status, headers, _) = call(&router, Version::HTTP_11).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONNECTION], "close");
        // HTTP/2 forbids the header and closes a connection with GOAWAY.
        let (status, headers, _) = call(&router, Version::HTTP_2).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!headers.contains_key(header::CONNECTION));
    }

    // Drain tests cover behavior that later changes to `listen` could break
    // without the other tests detecting it.

    #[tokio::test]
    async fn shutdown_lets_the_request_in_progress_finish() {
        let (server, started, release) = start_held(Limits::default());
        let in_progress = tokio::spawn(get(server.api, "/"));
        started.notified().await;

        server.stop.send(()).unwrap();
        // New clients are refused immediately.
        timeout(TOO_LONG, async {
            while TcpStream::connect(server.api).await.is_ok() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the listener still accepts");
        // `listen` still waits for the request in progress.
        sleep(A_MOMENT).await;
        assert!(!server.done.is_finished(), "did not wait for the request");

        release.notify_one();
        let response = in_progress.await.unwrap().unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.ends_with("finished"), "{response}");
        timeout(TOO_LONG, server.done).await.unwrap().unwrap();
    }

    /// Tests the same behavior over HTTP/2: the server sends GOAWAY, and the
    /// open stream still receives its response.
    #[tokio::test]
    async fn shutdown_lets_the_http2_request_in_progress_finish() {
        let (server, started, release) = start_held(Limits::default());
        let in_progress = tokio::spawn(http2_get(http2_client(server.api).await));
        started.notified().await;

        server.stop.send(()).unwrap();
        sleep(A_MOMENT).await;
        assert!(!server.done.is_finished(), "did not wait for the request");

        release.notify_one();
        assert_eq!(
            in_progress.await.unwrap(),
            (Version::HTTP_2, "finished".to_owned())
        );
        timeout(TOO_LONG, server.done).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn shutdown_cuts_off_a_request_that_does_not_finish() {
        let (server, started, _release) = start_held(Limits {
            shutdown: A_MOMENT,
            ..Limits::default()
        });
        let mut stuck = TcpStream::connect(server.api).await.unwrap();
        write_request(&mut stuck, "/", "close").await;
        started.notified().await;

        server.stop.send(()).unwrap();
        // The handler never resumes, so only `limits.shutdown` ends the wait.
        // The default of 20 seconds would fail this test.
        timeout(TOO_LONG, server.done)
            .await
            .expect("waited past the shutdown limit")
            .unwrap();
    }

    #[tokio::test]
    async fn the_probe_listener_adds_its_short_wait_to_the_shutdown_and_no_more() {
        let server = start(Limits {
            shutdown_delay: Duration::ZERO,
            // If the probe listener used these limits, the test would wait.
            header_read: NEVER,
            shutdown: NEVER,
            ..Limits::default()
        });
        // Leave probe headers incomplete. Only `PROBE_SHUTDOWN` ends this
        // in-progress connection.
        let mut stuck = TcpStream::connect(server.probes).await.unwrap();
        stuck.write_all(b"GET /livez HTTP/1.1\r\n").await.unwrap();
        // Let the server read those bytes before the signal.
        get(server.probes, "/livez").await.unwrap();

        server.stop.send(()).unwrap();
        timeout(TOO_LONG, server.done)
            .await
            .expect("the probe listener waited past its own limit")
            .unwrap();
    }
}

````
