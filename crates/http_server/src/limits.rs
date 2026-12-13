//! Define the server's resource limits.

use std::num::NonZeroUsize;
use std::time::Duration;

/// Define the API listener's resource limits.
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
    /// Additional connections wait in the socket queue. Each open connection uses a file
    /// descriptor, subject to the process limit. For example, on Linux:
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
    /// Set this above the number of connections kept open by the load balancer.
    /// Otherwise, a connection with a request can wait in the queue without a response.
    ///
    /// This cap guards descriptors and memory. Use `max_requests` to refuse excess work
    /// immediately with `503` rather than leave clients waiting in the connection queue.
    pub max_connections: NonZeroUsize,
    /// Maximum number of requests in progress at once, summed across all connections together.
    ///
    /// A request over this limit receives `503 Service Unavailable` immediately.
    /// The load balancer or reverse proxy can use that signal to select another replica.
    ///
    /// Set this to the concurrency that handlers and their backing resources can support.
    /// Without this limit, `max_connections` is the only upper bound.
    pub max_requests: NonZeroUsize,
    /// Maximum number of connections that can wait in the queue of the socket.
    ///
    /// The kernel lowers a larger number to its own maximum, which on Linux is
    /// `net.core.somaxconn`.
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
    /// Keep this value small. The server cannot set a deadline on a queued connection.
    /// A client past the reverse proxy can send a request and wait without a response.
    /// If the client gives up silently, the server still handles the queued request later.
    /// A large queue can prolong the work caused by a traffic spike.
    ///
    /// A short queue refuses excess connections, which clients can retry on another replica.
    /// It can also cause a replica to refuse some connections.
    pub backlog: u32,
    /// The time a client has to send each request's headers.
    ///
    /// Set this above the load balancer's idle timeout, so the two never close a connection at
    /// once and lose a request. The timer runs while the connection waits for a request, so it
    /// also limits keep-alive idle time: Hyper uses one timer for both. The load balancer or
    /// reverse proxy in front sends whole requests.
    pub header_read_timeout: Duration,
    /// The time a handler has to answer one request.
    ///
    /// After this time, the client gets `503 Service Unavailable`.
    ///
    /// The timeout ends when the handler returns its response. It does not cover a streamed
    /// response body, such as SSE. Give streaming handlers their own limit.
    pub request_timeout: Duration,
    /// The time between the shutdown signal and the end of accepting.
    ///
    /// During this delay, readiness fails while the server keeps accepting and answering
    /// requests, so the load balancer or reverse proxy can move traffic to another replica.
    ///
    /// Set this above the time the load balancer needs to stop sending requests.
    /// Allow for repeated failed probes and deregistration:
    ///
    /// ```text
    /// probe interval * failure threshold + deregistration time
    /// ```
    ///
    /// For example, a probe every 2 seconds with a threshold of 2, and 1
    /// second to deregister, needs at least 5 seconds.
    ///
    /// During the delay, responses carry `Connection: close`, so keep-alive connections close
    /// after their next response. When the delay ends, remaining idle connections close.
    /// A request sent on one at that moment is lost. A sufficient delay makes this rare
    /// because the load balancer has already stopped sending requests.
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
