//! Binds a socket and runs the HTTP interface on it. The outermost layer.

mod listener;

use std::future::{Future, pending};
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::time::Duration;

use axum::Router;
use thiserror::Error;
use tokio::net::{TcpListener, TcpSocket};
use tokio::signal;
use tokio::sync::oneshot;
use tokio::time::sleep;
use tracing::Instrument;

pub use self::listener::Limits;
use self::listener::{Places, listen};
use crate::adapter::{ConnectionUsage, Readiness, RequestLimits, probes, router};
use crate::service::Users;

/// File descriptors that the process needs besides one for each connection:
/// the standard streams, the listening sockets and those of the async
/// runtime. A process that also opens files or outbound connections needs
/// more room than this, which the check at bind cannot know.
const RESERVED_DESCRIPTORS: u64 = 16;

/// Connections open at once on the probe listener. A probe and a scrape each
/// take one for a moment, so a few are enough. The number is small so that
/// the port cannot take descriptors or memory from the API.
const PROBE_CONNECTIONS: NonZeroUsize = NonZeroUsize::new(32).unwrap();

/// Time the probe listener waits for its connections at the end. A probe is
/// answered in a moment, so this is not [`Limits::shutdown`]: that one would
/// add its whole length to the longest shutdown a second time.
const PROBE_SHUTDOWN: Duration = Duration::from_secs(1);

/// An error that kept the HTTP server from starting.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ServerError {
    /// The address is in use, is not local, or needs a permission.
    #[error("failed to listen on {addr}")]
    Bind {
        /// The address that was requested.
        addr: SocketAddr,
        /// The error from the operating system.
        #[source]
        source: io::Error,
    },
    /// The socket is bound but does not report its address.
    #[error("failed to read the address of the listener")]
    LocalAddr(#[source] io::Error),
    /// The process cannot open as many connections as [`Limits::connections`]
    /// allows. Without this check the server would start, and then fail to
    /// accept at the moment of the highest load.
    #[error(
        "the limit of {connections} connections needs {needed} file descriptors \
         and the process can open {available}; raise `ulimit -n` or lower the limit"
    )]
    DescriptorLimit {
        /// The connection limit that was requested.
        connections: usize,
        /// The descriptors that this many connections need.
        needed: u64,
        /// The soft limit on open file descriptors of the process.
        available: u64,
    },
}

/// A bound socket, its address, and the router it will serve.
#[derive(Debug)]
struct Endpoint {
    listener: TcpListener,
    addr: SocketAddr,
    router: Router,
}

impl Endpoint {
    fn bind(addr: SocketAddr, backlog: u32, router: Router) -> Result<Self, ServerError> {
        let listener =
            bind_listener(addr, backlog).map_err(|source| ServerError::Bind { addr, source })?;
        let addr = listener.local_addr().map_err(ServerError::LocalAddr)?;
        Ok(Self {
            listener,
            addr,
            router,
        })
    }
}

/// An HTTP server that is bound to its sockets and not yet running.
///
/// It has two listeners. The API listener takes the traffic of the clients.
/// The probe listener answers `/livez`, `/readyz` and `/metrics` on a port of
/// its own, with places of its own. A full API listener then cannot make a
/// probe wait, and a busy server is not restarted as if it were dead. Do not
/// route clients to the probe port.
///
/// Binding and running are two steps so that the caller can read the
/// addresses in between. That matters with port `0`, where the operating
/// system selects the port.
///
/// The server has no TLS and expects a load balancer or proxy in front of it.
#[derive(Debug)]
pub struct Server {
    api: Endpoint,
    probes: Endpoint,
    places: Places,
    readiness: Readiness,
    limits: Limits,
}

impl Server {
    /// Binds the API listener to `addr` and the probe listener to
    /// `probe_addr`, and prepares an empty user registry.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::DescriptorLimit`] if the process cannot open
    /// `limits.connections` connections, [`ServerError::Bind`] if a listener
    /// cannot bind, and [`ServerError::LocalAddr`] if a bound socket does not
    /// report its address.
    #[expect(
        clippy::unused_async,
        reason = "the sockets register with the Tokio runtime, and an async fn can only run inside one"
    )]
    pub async fn bind(
        addr: SocketAddr,
        probe_addr: SocketAddr,
        limits: Limits,
    ) -> Result<Self, ServerError> {
        check_descriptors(limits.connections.get())?;
        let places = Places::new(limits.connections);
        let readiness = Readiness::ready();
        let usage = {
            let places = places.clone();
            move || ConnectionUsage {
                open: places.open(),
                limit: places.limit(),
            }
        };
        Ok(Self {
            api: Endpoint::bind(
                addr,
                limits.backlog,
                router(
                    Users::default(),
                    readiness.clone(),
                    RequestLimits {
                        timeout: limits.request,
                        in_progress: limits.requests,
                    },
                ),
            )?,
            probes: Endpoint::bind(
                probe_addr,
                probe_limits(&limits).backlog,
                probes(readiness.clone(), usage),
            )?,
            places,
            readiness,
            limits,
        })
    }

    /// The address of the API listener, with the port that was assigned.
    pub fn local_addr(&self) -> SocketAddr {
        self.api.addr
    }

    /// The address of the probe listener, with the port that was assigned.
    pub fn probe_addr(&self) -> SocketAddr {
        self.probes.addr
    }

    /// Serves requests until `shutdown` resolves, then shuts down in four
    /// steps:
    ///
    /// 1. The readiness probe fails for [`Limits::shutdown_delay`]. The API
    ///    still accepts and answers, so that the load balancer can stop
    ///    routing here before a client is refused. Each HTTP/1 response has
    ///    `Connection: close`, so the balancer gives up its connections one
    ///    by one and not in the middle of a request.
    /// 2. The API socket closes. Requests in progress finish, and idle
    ///    connections close.
    /// 3. Every API connection is closed, or [`Limits::shutdown`] is over.
    /// 4. The probe socket closes, and the function returns after at most
    ///    one more second. The probes answer until here, so the orchestrator
    ///    sees a live server that is not ready for the whole of the drain.
    ///
    /// The longest shutdown is the delay plus the limit plus that second.
    ///
    /// If the limit of step 3 ends the wait, the tasks of the connections
    /// that are still open keep running until the runtime is dropped.
    ///
    /// An error on one connection or on an accept is logged and does not stop
    /// the server.
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        let Self {
            api,
            probes,
            places,
            readiness,
            limits,
        } = self;
        let stop = async {
            shutdown.await;
            readiness.withdraw();
            tracing::info!(
                delay = ?limits.shutdown_delay,
                "readiness withdrawn, still accepting until the delay is over"
            );
            sleep(limits.shutdown_delay).await;
        };
        let (api_closed, api_is_closed) = oneshot::channel::<()>();
        let serve_api = async {
            listen(api.listener, api.router, &limits, places, stop).await;
            // Only now may the probe listener stop.
            drop(api_closed);
        }
        .instrument(tracing::info_span!("api"));

        let probe_limits = probe_limits(&limits);
        let serve_probes = listen(
            probes.listener,
            probes.router,
            &probe_limits,
            Places::new(probe_limits.connections),
            async {
                // Resolves with an error when the sender is dropped.
                api_is_closed.await.ok();
            },
        )
        .instrument(tracing::info_span!("probes"));

        tokio::join!(serve_api, serve_probes);
    }
}

/// The limits of the probe listener: a small cap, a short wait at the end,
/// and the other times of the API.
fn probe_limits(limits: &Limits) -> Limits {
    Limits {
        connections: PROBE_CONNECTIONS,
        backlog: 64,
        shutdown: PROBE_SHUTDOWN,
        ..*limits
    }
}

/// Binds like `TcpListener::bind`, but with a queue of `backlog` connections
/// in place of the fixed 1024 of that function.
fn bind_listener(addr: SocketAddr, backlog: u32) -> io::Result<TcpListener> {
    let socket = if addr.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    // Lets a restarted server bind while connections of the old process are
    // still in TIME_WAIT. On Windows the option has another meaning: it lets
    // a second process take over the port.
    #[cfg(not(windows))]
    socket.set_reuseaddr(true)?;
    socket.bind(addr)?;
    socket.listen(backlog)
}

/// Fails if the process cannot hold `connections` open API connections and
/// the connections of the probe listener.
#[cfg(unix)]
fn check_descriptors(connections: usize) -> Result<(), ServerError> {
    use rustix::process::{Resource, getrlimit};

    // `None` is no limit.
    let Some(available) = getrlimit(Resource::Nofile).current else {
        return Ok(());
    };
    let probe_connections = u64::try_from(PROBE_CONNECTIONS.get()).unwrap_or(u64::MAX);
    let needed = u64::try_from(connections)
        .unwrap_or(u64::MAX)
        .saturating_add(probe_connections)
        .saturating_add(RESERVED_DESCRIPTORS);
    if needed > available {
        return Err(ServerError::DescriptorLimit {
            connections,
            needed,
            available,
        });
    }
    Ok(())
}

/// Other systems have no limit that this can read.
#[cfg(not(unix))]
fn check_descriptors(_connections: usize) -> Result<(), ServerError> {
    Ok(())
}

/// Resolves when the process receives Ctrl+C or, on Unix, `SIGTERM`.
///
/// Pass it to [`Server::run`]. If a signal handler cannot be installed, the
/// error is logged and that signal is ignored.
pub async fn shutdown_signal() {
    let interrupt = async {
        if let Err(error) = signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for Ctrl+C");
            pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = pending::<()>();

    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
    tracing::info!("shutdown signal received");
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::*;

    /// Port `0` asks the operating system for a free port.
    const ANY_LOCAL_PORT: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, 0);

    /// Longer than any step of a passing test takes.
    const TOO_LONG: Duration = Duration::from_secs(10);

    /// A limit that a test must not reach. It is far above `TOO_LONG`, so a
    /// test that waits for it fails on `TOO_LONG` first, also on a slow
    /// machine.
    const NEVER: Duration = Duration::from_mins(10);

    /// Long enough for the server to answer if it is going to.
    const A_MOMENT: Duration = Duration::from_millis(100);

    async fn bind_any(limits: Limits) -> Server {
        Server::bind(ANY_LOCAL_PORT.into(), ANY_LOCAL_PORT.into(), limits)
            .await
            .unwrap()
    }

    /// A server that runs in a task until `stop` is sent.
    struct Running {
        api: SocketAddr,
        probes: SocketAddr,
        stop: oneshot::Sender<()>,
        done: JoinHandle<()>,
    }

    async fn start(limits: Limits) -> Running {
        let server = bind_any(limits).await;
        let (api, probes) = (server.local_addr(), server.probe_addr());
        let (stop, stopped) = oneshot::channel::<()>();
        let done = tokio::spawn(server.run(async {
            stopped.await.ok();
        }));
        Running {
            api,
            probes,
            stop,
            done,
        }
    }

    /// Sends one request and returns the response, or the error of the connect.
    async fn get(addr: SocketAddr, path: &str) -> io::Result<String> {
        let mut stream = TcpStream::connect(addr).await?;
        let request = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await?;
        Ok(response)
    }

    #[tokio::test]
    async fn bind_reports_the_assigned_ports() {
        let server = bind_any(Limits::default()).await;
        assert_ne!(server.local_addr().port(), 0);
        assert_ne!(server.probe_addr().port(), 0);
        assert_ne!(server.local_addr(), server.probe_addr());
    }

    #[tokio::test]
    async fn bind_works_on_ipv6() {
        let any: SocketAddr = "[::1]:0".parse().unwrap();
        let server = Server::bind(any, any, Limits::default()).await;
        // A machine without IPv6 cannot bind, and that is not a failure here.
        if let Ok(server) = server {
            assert!(server.local_addr().is_ipv6());
        }
    }

    #[tokio::test]
    async fn bind_fails_on_an_address_in_use() {
        let first = bind_any(Limits::default()).await;
        for taken in [first.local_addr(), first.probe_addr()] {
            let as_api = Server::bind(taken, ANY_LOCAL_PORT.into(), Limits::default()).await;
            let as_probes = Server::bind(ANY_LOCAL_PORT.into(), taken, Limits::default()).await;
            for error in [as_api.unwrap_err(), as_probes.unwrap_err()] {
                assert!(
                    matches!(error, ServerError::Bind { addr, .. } if addr == taken),
                    "{error:?}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bind_fails_if_the_connections_do_not_fit_in_the_descriptor_limit() {
        // The largest limit a process can have is far below this.
        let limits = Limits {
            connections: NonZeroUsize::MAX,
            ..Limits::default()
        };
        let error = Server::bind(ANY_LOCAL_PORT.into(), ANY_LOCAL_PORT.into(), limits)
            .await
            .unwrap_err();
        assert!(
            matches!(error, ServerError::DescriptorLimit { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("ulimit -n"), "{error}");
    }

    #[tokio::test]
    async fn run_serves_the_users_until_the_shutdown_future_resolves() {
        let server = start(Limits {
            shutdown_delay: Duration::ZERO,
            ..Limits::default()
        })
        .await;

        let response = get(server.api, "/users").await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.ends_with("[]"), "{response}");

        server.stop.send(()).unwrap();
        timeout(TOO_LONG, server.done).await.unwrap().unwrap();
        assert!(get(server.api, "/users").await.is_err(), "API still open");
        assert!(
            get(server.probes, "/livez").await.is_err(),
            "probes still open"
        );
    }

    #[tokio::test]
    async fn each_listener_serves_only_its_own_routes() {
        let server = start(Limits::default()).await;
        let on_probes = get(server.probes, "/users").await.unwrap();
        assert!(on_probes.starts_with("HTTP/1.1 404"), "{on_probes}");
        let on_api = get(server.api, "/livez").await.unwrap();
        assert!(on_api.starts_with("HTTP/1.1 404"), "{on_api}");
    }

    /// The reason for the second listener.
    #[tokio::test]
    async fn the_probes_answer_while_the_api_listener_is_full() {
        let server = start(Limits {
            connections: NonZeroUsize::new(2).unwrap(),
            ..Limits::default()
        })
        .await;
        // They send nothing, and hold every place of the API.
        let _held = [
            TcpStream::connect(server.api).await.unwrap(),
            TcpStream::connect(server.api).await.unwrap(),
        ];

        // The metrics say when both are open, and so does a client: it waits.
        timeout(TOO_LONG, async {
            loop {
                let metrics = get(server.probes, "/metrics").await.unwrap();
                if metrics.contains("\naxum_1_connections_open 2\n") {
                    break assert!(metrics.contains("\naxum_1_connections_limit 2\n"));
                }
            }
        })
        .await
        .expect("the metrics never showed a full listener");
        let waits = timeout(A_MOMENT, get(server.api, "/users")).await;
        assert!(waits.is_err(), "the API answered over its cap");

        let live = timeout(TOO_LONG, get(server.probes, "/livez")).await;
        assert!(live.unwrap().unwrap().starts_with("HTTP/1.1 200 OK"));
        let ready = timeout(TOO_LONG, get(server.probes, "/readyz")).await;
        assert!(ready.unwrap().unwrap().starts_with("HTTP/1.1 200 OK"));
    }

    #[tokio::test]
    async fn the_delay_fails_the_readiness_probe_and_still_serves_clients() {
        let server = start(Limits {
            // The test ends inside the delay, however slow the machine is.
            // That the API closes after the delay is the test above, with a
            // delay of zero.
            shutdown_delay: NEVER,
            ..Limits::default()
        })
        .await;
        let ready = get(server.probes, "/readyz").await.unwrap();
        assert!(ready.starts_with("HTTP/1.1 200 OK"), "{ready}");

        server.stop.send(()).unwrap();
        // The first probes can still say ready, in the moment before the
        // signal arrives.
        let not_ready = timeout(TOO_LONG, async {
            loop {
                let response = get(server.probes, "/readyz").await.unwrap();
                if !response.starts_with("HTTP/1.1 200 OK") {
                    break response;
                }
            }
        })
        .await
        .unwrap();
        assert!(
            not_ready.starts_with("HTTP/1.1 503 Service Unavailable"),
            "{not_ready}"
        );

        // The server is not ready, but it is alive and it works.
        let live = get(server.probes, "/livez").await.unwrap();
        assert!(live.starts_with("HTTP/1.1 200 OK"), "{live}");
        let users = get(server.api, "/users")
            .await
            .expect("refused in the delay");
        assert!(users.starts_with("HTTP/1.1 200 OK"), "{users}");
        assert!(!server.done.is_finished());
    }

    #[tokio::test]
    async fn responses_in_the_delay_end_a_keep_alive_connection() {
        /// Sends a request that asks to keep the connection, and returns
        /// the first bytes of the response, which hold all of its headers.
        async fn keep_alive_get(stream: &mut TcpStream) -> String {
            stream
                .write_all(b"GET /users HTTP/1.1\r\nHost: test\r\nConnection: keep-alive\r\n\r\n")
                .await
                .unwrap();
            let mut head = [0; 1024];
            let count = timeout(TOO_LONG, stream.read(&mut head))
                .await
                .expect("no response")
                .unwrap();
            String::from_utf8_lossy(&head[..count]).to_lowercase()
        }

        let server = start(Limits {
            shutdown_delay: NEVER,
            ..Limits::default()
        })
        .await;
        let mut stream = TcpStream::connect(server.api).await.unwrap();
        let before = keep_alive_get(&mut stream).await;
        assert!(before.starts_with("http/1.1 200 ok"), "{before}");
        assert!(!before.contains("connection: close"), "{before}");

        server.stop.send(()).unwrap();
        timeout(TOO_LONG, async {
            while get(server.probes, "/readyz")
                .await
                .unwrap()
                .starts_with("HTTP/1.1 200 OK")
            {}
        })
        .await
        .unwrap();

        // The same connection, still open and still served. Now the response
        // tells the balancer to close it, and the server ends it too.
        let after = keep_alive_get(&mut stream).await;
        assert!(after.starts_with("http/1.1 200 ok"), "{after}");
        assert!(after.contains("\r\nconnection: close\r\n"), "{after}");
        let mut rest = Vec::new();
        timeout(TOO_LONG, stream.read_to_end(&mut rest))
            .await
            .expect("the connection stayed open")
            .unwrap();
    }

    #[tokio::test]
    async fn a_request_over_the_limit_is_refused_and_the_server_recovers() {
        let server = start(Limits {
            requests: NonZeroUsize::MIN,
            ..Limits::default()
        })
        .await;
        // A request in progress: its headers arrived and its body did not.
        let mut held = TcpStream::connect(server.api).await.unwrap();
        held.write_all(
            b"POST /users HTTP/1.1\r\nHost: test\r\n\
              Content-Type: application/json\r\nContent-Length: 14\r\n\r\n",
        )
        .await
        .unwrap();

        // It takes the only slot a moment after its headers arrive.
        let shed = timeout(TOO_LONG, async {
            loop {
                let response = get(server.api, "/users").await.unwrap();
                if !response.starts_with("HTTP/1.1 200 OK") {
                    break response;
                }
            }
        })
        .await
        .expect("the limit never refused a request");
        assert!(shed.starts_with("HTTP/1.1 503"), "{shed}");
        assert!(
            shed.ends_with(r#"{"error":"server is at capacity"}"#),
            "{shed}"
        );
        // The probes are not behind the limit.
        let live = get(server.probes, "/livez").await.unwrap();
        assert!(live.starts_with("HTTP/1.1 200 OK"), "{live}");

        // The held request finishes, and its slot is free again.
        held.write_all(br#"{"name":"Ada"}"#).await.unwrap();
        let mut created = [0; 12];
        held.read_exact(&mut created).await.unwrap();
        assert_eq!(&created, b"HTTP/1.1 201");
        let after = get(server.api, "/users").await.unwrap();
        assert!(after.starts_with("HTTP/1.1 200 OK"), "{after}");
    }

    #[tokio::test]
    async fn the_probes_answer_while_the_api_drains() {
        let server = start(Limits {
            shutdown_delay: Duration::ZERO,
            // The drain below ends when the test ends the request, not here.
            request: NEVER,
            shutdown: NEVER,
            ..Limits::default()
        })
        .await;
        // A request in progress: the headers arrived and the body did not,
        // so the connection cannot close gracefully.
        let mut stuck = TcpStream::connect(server.api).await.unwrap();
        stuck
            .write_all(
                b"POST /users HTTP/1.1\r\nHost: test\r\n\
                  Content-Type: application/json\r\nContent-Length: 100\r\n\r\n{",
            )
            .await
            .unwrap();
        // Lets the server read those bytes before the signal.
        get(server.api, "/users").await.unwrap();

        server.stop.send(()).unwrap();
        timeout(TOO_LONG, async {
            while get(server.api, "/users").await.is_ok() {}
        })
        .await
        .expect("the API listener still accepts");

        // The API is closed and drains. The probes still say what is true.
        let live = get(server.probes, "/livez").await.expect("probes closed");
        assert!(live.starts_with("HTTP/1.1 200 OK"), "{live}");
        let ready = get(server.probes, "/readyz").await.expect("probes closed");
        assert!(ready.starts_with("HTTP/1.1 503"), "{ready}");
        assert!(!server.done.is_finished());

        // The client leaves, the drain ends, and the probes close after it.
        drop(stuck);
        timeout(TOO_LONG, server.done).await.unwrap().unwrap();
        assert!(
            get(server.probes, "/livez").await.is_err(),
            "probes still open"
        );
    }

    #[tokio::test]
    async fn the_probe_listener_adds_one_second_to_the_shutdown_and_no_more() {
        let server = start(Limits {
            shutdown_delay: Duration::ZERO,
            // If the probe listener used these, the test would wait for them.
            header_read: NEVER,
            shutdown: NEVER,
            ..Limits::default()
        })
        .await;
        // A probe that stops in the middle of its headers. The connection is
        // in progress, so only the limit of the probe listener ends it.
        let mut stuck = TcpStream::connect(server.probes).await.unwrap();
        stuck.write_all(b"GET /livez HTTP/1.1\r\n").await.unwrap();
        // Lets the server read those bytes before the signal.
        get(server.probes, "/livez").await.unwrap();

        server.stop.send(()).unwrap();
        timeout(TOO_LONG, server.done)
            .await
            .expect("the probe listener waited past its own limit")
            .unwrap();
    }
}
