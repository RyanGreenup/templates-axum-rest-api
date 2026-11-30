//! The limits that keep the server inside its resources.

use std::num::NonZeroUsize;
use std::time::Duration;

/// Describes the limits of the API listener.
///
/// These limits ensure a listening server will remain within its allocated
/// resources, rather than e.g. crawling or OOM.
///
/// # Examples
///
/// ```rust
/// use std::time::Duration;
///
/// let limits = http_server::Limits {
///     request_timeout: Duration::from_secs(2),
///     ..http_server::Limits::default()
/// };
/// assert!(limits.shutdown_timeout > limits.request_timeout);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Maximum number of open connections.
    ///
    /// Additional connections wait in the queue of the socket.
    ///
    /// Each connection consumes a file descriptor, which the kernel configures with an
    /// upper bound, e.g. Linux:
    ///
    /// ```sh
    /// ulimit -Sn
    /// ulimit -Hn
    /// ```
    ///
    /// ```text
    /// 524288
    /// 524288
    /// ```
    ///
    /// Set this well above the number of connections that the load balancer keeps open to make sure
    /// a connection that sends a request isn't left waiting in a queue without a response.
    ///
    /// This cap guards both descriptors and memory, so the server should only reach it
    /// when something is wrong. To refuse excess work, use the `max_requests` limit, which
    /// answers immediately with e.g. `503`, otherwise a client will connect past the
    /// load balancer / reverse proxy and sit in a queue with no connection or feedback.
    pub max_connections: NonZeroUsize,
    /// Maximum number of requests in progress at once, summed across all connections together.
    ///
    /// A request over this limit gets `503 Service Unavailable` immediately and does
    /// not start. The load balancer / reverse proxy can use that signal to then send
    /// it to another replica.
    ///
    /// Set this to the number of requests that the handlers, and resources backing
    /// them, can deal with at once. Without this limit, the only upper bound is
    /// `max_connections`.
    pub max_requests: NonZeroUsize,
    /// Maximum number of connections that can wait in the queue of the socket.
    ///
    /// The kernel lowers a larger number to its own maximum. On Linux, that maximum is `net.core.somaxconn`.
    ///
    /// ```bash
    /// sysctl net.core.somaxconn
    /// cat /proc/sys/net/core/somaxconn
    /// ```
    ///
    /// ```text
    /// net.core.somaxconn = 4096
    /// 4096
    /// ```
    ///
    /// Keep this value small. The server can't put a deadline on a connection in the
    /// queue. The client will see an open connection (as they got past the reverse
    /// proxy / load balancer), so it will send a request with no response and no
    /// connection timeout. If a client gives up waiting in silence its request will
    /// stay in queue meaning the server later does the cleanup for a client that left,
    /// this could turn a large spike into a moderate amount of work and drag it out.
    ///
    /// A short queue refuses the excess connections, and a refused client could then
    /// retry on another replica. The cost is that a replica may refuse a few
    /// connections.
    pub backlog: u32,
    /// The time a client has to send the headers of each request.
    ///
    /// Set this above the idle timeout of the load balancer. If it is lower,
    /// the two can close a connection at the same moment and lose a request.
    ///
    /// The time starts when the connection waits for a request. So, this is also the longest time
    /// that a keep-alive connection stays idle.
    ///
    /// hyper has one timer for idle time and for headers, so a client can also take
    /// this long to send its headers. That's fine because the load balancer / reverse
    /// proxy in front sends whole requests.
    pub header_read_timeout: Duration,
    /// The time a handler has to answer one request.
    ///
    /// After this time, the client gets `503 Service Unavailable`.
    ///
    /// The time ends when the handler returns its response, so it does not cover a body
    /// that the handler streams over (think e.g. SSE as in the context of LLM output).
    /// Give a handler that streams its own limit.
    pub request_timeout: Duration,
    /// The time between the shutdown signal and the end of accepting.
    ///
    /// In this time, the readiness probe fails (like a non-zero exit code) so the load
    /// balancer / reverse proxy can use that indication to route traffic to another
    /// replica. The server continues working as before, like drawing the curtains on a
    /// restaurant closing up.
    ///
    /// Set this above the time that the load balancer needs to stop sending
    /// requests here. One failed probe is usually not enough for that. The load
    /// balancer marks the server down only after several failed probes in a
    /// row, and then needs time to deregister it:
    ///
    /// ```text
    /// probe interval * failure threshold + deregistration time
    /// ```
    ///
    /// For example, a probe every 2 seconds with a threshold of 2, and 1
    /// second to deregister, needs at least 5 seconds.
    ///
    /// During the delay, each response has `Connection: close`, so each keep-alive
    /// connection closes after its next response. When the delay ends, the server
    /// closes the connections that are still idle. If the load balancer sends a request
    /// on one of them at that moment, the request is lost. A long enough delay means
    /// that should be rare, because the load balancer has already stopped sending
    /// requests here.
    pub shutdown_delay: Duration,
    /// The time open connections have to finish after accepting ends.
    ///
    /// Set this above `request_timeout`.
    ///
    /// The longest shutdown is `shutdown_delay` + this + one second for the probe
    /// listener. Keep that total below the time that the orchestrator waits before it
    /// kills the process.
    pub shutdown_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_connections: const { NonZeroUsize::new(1000).unwrap() },
            max_requests: const { NonZeroUsize::new(500).unwrap() },
            backlog: 128,
            header_read_timeout: Duration::from_secs(75),
            request_timeout: Duration::from_secs(10),
            shutdown_delay: Duration::from_secs(5),
            shutdown_timeout: Duration::from_secs(20),
        }
    }
}

pub(crate) const PROBE_LIMITS: ProbeLimits = ProbeLimits {
    max_connections: NonZeroUsize::new(32).unwrap(),
    backlog: 64,
    shutdown_timeout: Duration::from_secs(1),
};

pub(crate) struct ProbeLimits {
    pub(crate) max_connections: NonZeroUsize,
    pub(crate) backlog: u32,
    /// Probes drain after the API, so this is shorter than the default
    /// [`Limits::shutdown_timeout`] to keep total shutdown time short.
    pub(crate) shutdown_timeout: Duration,
}
