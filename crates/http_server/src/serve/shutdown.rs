//! Runs the API and probe listeners through graceful shutdown.

use axum::Router;
use tokio::sync::oneshot;
use tokio::time::sleep;
use tracing::Instrument;

use super::connections::{ConnectionTimeouts, Places, serve_connections};
use super::probes;
use super::readiness::ReadinessSwitch;
use super::request_policy::{RequestLimits, protect};
use crate::limits::PROBE_LIMITS;
use crate::listeners::Listeners;

pub(super) async fn serve_until_shut_down(
    listeners: Listeners,
    app: Router,
    shutdown_signal: impl Future<Output = ()>,
) {
    let Listeners {
        api,
        probes,
        limits,
        ..
    } = listeners;
    let readiness_switch = ReadinessSwitch::ready();
    let readiness = readiness_switch.readiness();
    let api_places = Places::new(limits.max_connections);

    let protected_app = protect(
        app,
        readiness.clone(),
        RequestLimits {
            timeout: limits.request_timeout,
            max_in_progress: limits.max_requests,
        },
    );
    let probe_router = probes::router(readiness, api_places.clone());

    let api_stops_accepting = async {
        shutdown_signal.await;
        readiness_switch.withdraw();
        tracing::info!(
            delay = ?limits.shutdown_delay,
            "readiness withdrawn, still accepting until the delay is over"
        );
        sleep(limits.shutdown_delay).await;
    };
    let (api_has_drained, wait_for_api_to_drain) = oneshot::channel::<()>();

    let serve_api = async {
        let timeouts = ConnectionTimeouts {
            header_read: limits.header_read_timeout,
            drain: limits.shutdown_timeout,
        };
        serve_connections(
            api,
            protected_app,
            api_places,
            timeouts,
            api_stops_accepting,
        )
        .await;
        drop(api_has_drained);
    }
    .instrument(tracing::info_span!("api"));

    let serve_probes = serve_connections(
        probes,
        probe_router,
        Places::new(PROBE_LIMITS.max_connections),
        ConnectionTimeouts {
            header_read: limits.header_read_timeout,
            drain: PROBE_LIMITS.shutdown_timeout,
        },
        async {
            // Resolves with an error when the sender is dropped.
            wait_for_api_to_drain.await.ok();
        },
    )
    .instrument(tracing::info_span!("probes"));

    tokio::join!(serve_api, serve_probes);
}

#[cfg(test)]
mod tests {
    use std::future::IntoFuture;
    use std::io;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::num::NonZeroUsize;
    use std::time::Duration;

    use axum::routing::{get, post};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::*;
    use crate::{Limits, SocketAddrs, serve};

    /// Port `0` asks the operating system for a free port.
    const ANY_LOCAL_PORT: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

    /// Indicates the upper bound for a test to pass.
    const TOO_LONG: Duration = Duration::from_secs(10);

    /// A limit that a test should not reach.
    ///
    /// It is far above `TOO_LONG`, so a test that waits for it fails on `TOO_LONG`
    /// first, also on a slow machine.
    const NEVER: Duration = Duration::from_mins(10);

    /// Long enough for the server to answer if it is ever going to.
    const A_MOMENT: Duration = Duration::from_millis(100);

    /// `GET /` answers at once. `POST /echo` answers once its whole body arrived, so a request
    /// with half a body is a request in progress.
    fn app() -> Router {
        Router::new()
            .route("/", get(async || "hello"))
            .route("/echo", post(async |body: String| body))
    }

    /// A server that runs in a task until `stop` is sent.
    struct Running {
        api: SocketAddr,
        probes: SocketAddr,
        stop: oneshot::Sender<()>,
        done: JoinHandle<()>,
    }

    async fn start(limits: Limits) -> Running {
        let any_local_ports = SocketAddrs {
            api: ANY_LOCAL_PORT,
            probes: ANY_LOCAL_PORT,
        };
        let listeners = Listeners::bind(any_local_ports, limits).await.unwrap();
        let SocketAddrs { api, probes } = listeners.local_addrs();
        let (stop, stopped) = oneshot::channel::<()>();
        let done = tokio::spawn(
            serve(listeners, app())
                .with_graceful_shutdown(async {
                    stopped.await.ok();
                })
                .into_future(),
        );
        Running {
            api,
            probes,
            stop,
            done,
        }
    }

    /// Sends one request and returns the response, or the error of the connect.
    async fn get_path(addr: SocketAddr, path: &str) -> io::Result<String> {
        let mut stream = TcpStream::connect(addr).await?;
        let request = format!("GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await?;
        Ok(response)
    }

    /// Sends the headers of a `POST /echo` that promises `content_length` bytes of body.
    async fn begin_echo(addr: SocketAddr, content_length: usize) -> TcpStream {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "POST /echo HTTP/1.1\r\nHost: test\r\n\
             Content-Type: text/plain\r\nContent-Length: {content_length}\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream
    }

    #[tokio::test]
    async fn serve_answers_until_the_shutdown_signal_resolves() {
        let server = start(Limits {
            shutdown_delay: Duration::ZERO,
            ..Limits::default()
        })
        .await;

        let response = get_path(server.api, "/").await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.ends_with("hello"), "{response}");

        server.stop.send(()).unwrap();
        timeout(TOO_LONG, server.done).await.unwrap().unwrap();
        assert!(get_path(server.api, "/").await.is_err(), "API still open");
        assert!(
            get_path(server.probes, "/livez").await.is_err(),
            "probes still open"
        );
    }

    #[tokio::test]
    async fn each_listener_serves_only_its_own_routes() {
        let server = start(Limits::default()).await;
        let on_probes = get_path(server.probes, "/").await.unwrap();
        assert!(on_probes.starts_with("HTTP/1.1 404"), "{on_probes}");
        let on_api = get_path(server.api, "/livez").await.unwrap();
        assert!(on_api.starts_with("HTTP/1.1 404"), "{on_api}");
    }

    /// The reason for the second listener.
    #[tokio::test]
    async fn the_probes_answer_while_the_api_listener_is_full() {
        let server = start(Limits {
            max_connections: NonZeroUsize::new(2).unwrap(),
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
                let metrics = get_path(server.probes, "/metrics").await.unwrap();
                if metrics.contains("\nhttp_server_connections_open 2\n") {
                    break assert!(metrics.contains("\nhttp_server_connections_limit 2\n"));
                }
            }
        })
        .await
        .expect("the metrics never showed a full listener");
        let waits = timeout(A_MOMENT, get_path(server.api, "/")).await;
        assert!(waits.is_err(), "the API answered over its cap");

        let live = timeout(TOO_LONG, get_path(server.probes, "/livez")).await;
        assert!(live.unwrap().unwrap().starts_with("HTTP/1.1 200 OK"));
        let ready = timeout(TOO_LONG, get_path(server.probes, "/readyz")).await;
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
        let ready = get_path(server.probes, "/readyz").await.unwrap();
        assert!(ready.starts_with("HTTP/1.1 200 OK"), "{ready}");

        server.stop.send(()).unwrap();
        // The first probes can still say ready, in the moment before the
        // signal arrives.
        let not_ready = timeout(TOO_LONG, async {
            loop {
                let response = get_path(server.probes, "/readyz").await.unwrap();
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
        let live = get_path(server.probes, "/livez").await.unwrap();
        assert!(live.starts_with("HTTP/1.1 200 OK"), "{live}");
        let hello = get_path(server.api, "/")
            .await
            .expect("refused in the delay");
        assert!(hello.starts_with("HTTP/1.1 200 OK"), "{hello}");
        assert!(!server.done.is_finished());
    }

    #[tokio::test]
    async fn responses_in_the_delay_end_a_keep_alive_connection() {
        /// Sends a request that asks to keep the connection, and returns
        /// the first bytes of the response, which hold all of its headers.
        async fn keep_alive_get(stream: &mut TcpStream) -> String {
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: test\r\nConnection: keep-alive\r\n\r\n")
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
            while get_path(server.probes, "/readyz")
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
            max_requests: NonZeroUsize::MIN,
            ..Limits::default()
        })
        .await;
        let body = b"fourteen bytes";
        let mut held = begin_echo(server.api, body.len()).await;

        // It takes the only slot a moment after its headers arrive.
        let shed = timeout(TOO_LONG, async {
            loop {
                let response = get_path(server.api, "/").await.unwrap();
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
        let live = get_path(server.probes, "/livez").await.unwrap();
        assert!(live.starts_with("HTTP/1.1 200 OK"), "{live}");

        // The held request finishes, and its slot is free again.
        held.write_all(body).await.unwrap();
        let mut answered = [0; 12];
        held.read_exact(&mut answered).await.unwrap();
        assert_eq!(&answered, b"HTTP/1.1 200");
        let after = get_path(server.api, "/").await.unwrap();
        assert!(after.starts_with("HTTP/1.1 200 OK"), "{after}");
    }

    #[tokio::test]
    async fn the_probes_answer_while_the_api_drains() {
        let server = start(Limits {
            shutdown_delay: Duration::ZERO,
            // The drain below ends when the test ends the request, not here.
            request_timeout: NEVER,
            shutdown_timeout: NEVER,
            ..Limits::default()
        })
        .await;
        // A request in progress: the headers arrived and the body did not,
        // so the connection cannot close gracefully.
        let stuck = begin_echo(server.api, 100).await;
        // Lets the server read those bytes before the signal.
        get_path(server.api, "/").await.unwrap();

        server.stop.send(()).unwrap();
        timeout(TOO_LONG, async {
            while get_path(server.api, "/").await.is_ok() {}
        })
        .await
        .expect("the API listener still accepts");

        // The API is closed and drains. The probes still say what is true.
        let live = get_path(server.probes, "/livez")
            .await
            .expect("probes closed");
        assert!(live.starts_with("HTTP/1.1 200 OK"), "{live}");
        let ready = get_path(server.probes, "/readyz")
            .await
            .expect("probes closed");
        assert!(ready.starts_with("HTTP/1.1 503"), "{ready}");
        assert!(!server.done.is_finished());

        // The client leaves, the drain ends, and the probes close after it.
        drop(stuck);
        timeout(TOO_LONG, server.done).await.unwrap().unwrap();
        assert!(
            get_path(server.probes, "/livez").await.is_err(),
            "probes still open"
        );
    }

    #[tokio::test]
    async fn the_probe_listener_adds_one_second_to_the_shutdown_and_no_more() {
        let server = start(Limits {
            shutdown_delay: Duration::ZERO,
            // If the probe listener used these, the test would wait for them.
            header_read_timeout: NEVER,
            shutdown_timeout: NEVER,
            ..Limits::default()
        })
        .await;
        // A probe that stops in the middle of its headers. The connection is
        // in progress, so only the limit of the probe listener ends it.
        let mut stuck = TcpStream::connect(server.probes).await.unwrap();
        stuck.write_all(b"GET /livez HTTP/1.1\r\n").await.unwrap();
        // Lets the server read those bytes before the signal.
        get_path(server.probes, "/livez").await.unwrap();

        server.stop.send(()).unwrap();
        timeout(TOO_LONG, server.done)
            .await
            .expect("the probe listener waited past its own limit")
            .unwrap();
    }
}
