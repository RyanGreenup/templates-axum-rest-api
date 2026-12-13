//! Binds the API socket and the probe socket.

mod descriptor_limit;

use std::io;
use std::net::SocketAddr;

use thiserror::Error;
use tokio::net::{TcpListener, TcpSocket};

use self::descriptor_limit::ensure_descriptors_for;
use crate::limits::{Limits, PROBE_LIMITS};

/// Addresss to listen on for API and probes
///
/// Ip address and Port for both the API and probe listeners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SocketAddrs {
    /// The address for client traffic.
    pub api: SocketAddr,
    /// The address for `/livez`, `/readyz` and `/metrics`. Do not route clients here.
    pub probes: SocketAddr,
}

/// Describe a listener binding failure.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum BindError {
    /// Creating, configuring, binding or listening on the socket failed.
    #[error("failed to listen on {addr}")]
    Listen {
        /// The requested address.
        addr: SocketAddr,
        /// The operating system error.
        #[source]
        source: io::Error,
    },
    /// The socket is bound but does not report its address.
    #[error("failed to read the address of the listener")]
    LocalAddr(#[source] io::Error),
    /// The process cannot open as many connections as [`Limits::max_connections`] allows.
    ///
    /// [`Listeners::bind`] raises a low soft limit up to the hard limit. This error means the
    /// hard limit is too low.
    #[error(
        "the limit of {max_connections} connections needs {needed} file descriptors, \
         but the process can open only {available}; raise its limit (`ulimit -n`) \
         or lower the connection limit"
    )]
    DescriptorLimit {
        /// The requested connection limit.
        max_connections: usize,
        /// The descriptors needed for the connection limit.
        needed: u64,
        /// The hard limit, or the soft limit when the need is too large to count.
        available: u64,
    },
    /// The operating system refused to raise the soft limit on open files, even to the number
    /// that the connections need.
    ///
    /// The hard limit allows the raise, so a cap of the system stops it, such as
    /// `kern.maxfilesperproc` on macOS. `ulimit -n` cannot lift that cap.
    #[error(
        "the limit of {max_connections} connections needs {needed} file descriptors, and the \
         operating system refused to raise the soft limit from {soft}; lower the connection \
         limit or raise the system's cap on open files per process"
    )]
    DescriptorRaiseRefused {
        /// The requested connection limit.
        max_connections: usize,
        /// The descriptors needed for the connection limit.
        needed: u64,
        /// The soft limit, which still applies.
        soft: u64,
        /// The error from the last refused raise.
        #[source]
        source: io::Error,
    },
}

/// Define bound API and probe sockets with their serving limits.
///
/// Binding is separated from serving so a caller can read port back when using port
/// `0`.
#[derive(Debug)]
pub struct Listeners {
    pub(crate) api: TcpListener,
    pub(crate) probes: TcpListener,
    pub(crate) limits: Limits,
    local_addrs: SocketAddrs,
}

impl Listeners {
    /// Bind the API and probe sockets.
    ///
    /// # Errors
    ///
    /// - [`BindError::DescriptorLimit`]
    ///   
    ///   if the hard limit cannot hold the connections, and
    ///   
    /// - [`BindError::DescriptorRaiseRefused`]
    ///   
    ///   If the system refuses to raise the soft limit.
    ///   
    /// - [`BindError::Listen`]
    ///   
    ///   if creating, configuring, binding or listening on a socket fails.
    ///   
    /// - [`BindError::LocalAddr`]
    ///   
    ///   if a bound socket does not report its address.
    #[expect(
        clippy::unused_async,
        reason = "the sockets register with the Tokio runtime, and an async fn can only run inside one"
    )]
    pub async fn bind(addrs: SocketAddrs, limits: Limits) -> Result<Self, BindError> {
        // Check there's enough file descriptors, otherwise fail fast
        ensure_descriptors_for(limits.max_connections)?;
        let (api, api_addr) = listen_on(addrs.api, limits.backlog)?;
        let (probes, probes_addr) = listen_on(addrs.probes, PROBE_LIMITS.backlog)?;
        Ok(Self {
            api,
            probes,
            limits,
            local_addrs: SocketAddrs {
                api: api_addr,
                probes: probes_addr,
            },
        })
    }

    /// Return the bound addresses.
    ///
    /// If you passed port `0` to [`Self::bind`], these addresses report the ports
    /// that the operating system assigned.
    pub fn local_addrs(&self) -> SocketAddrs {
        self.local_addrs
    }
}

fn listen_on(addr: SocketAddr, backlog: u32) -> Result<(TcpListener, SocketAddr), BindError> {
    let listener =
        listen_with_backlog(addr, backlog).map_err(|source| BindError::Listen { addr, source })?;
    let local_addr = listener.local_addr().map_err(BindError::LocalAddr)?;
    Ok((listener, local_addr))
}

/// The size in bytes to request for each socket buffer.
///
/// Without a size, the kernel grows each buffer to several megabytes. Linux doubles the
/// requested size for its bookkeeping, so each direction holds at most 16 KiB. Socket buffers
/// count against the container memory budget in `deploy/k8s/deployment.yaml`.
///
/// Small buffers can reduce throughput for large responses. For an application that
/// sends large bodies, raise this and the memory limit together.
const SOCKET_BUFFER_BYTES: u32 = 8 * 1024;

/// Bind a socket with a backlog
///
/// This uses a socket directly because which `TcpListener::bind` does not accept a
/// bound on the backlog of connections, although `mio` always passes `128`, it's better to be
/// explicit than trusting.
///
///
/// ## Comparison of `TcpListener` and Sockets
/// The code traces the same path and ultimately it just wraps `mio::TcpListener`.
///
///
/// 1. Backlog.
///    - `mio` always passes `128`, this function is variable. Linux also caps the value at `net.core.somaxconn`.
/// 2. Socket buffers.
///    - This sets `SO_SNDBUF` and `SO_RCVBUF` before `listen`, so every accepted connection inherits them.
///    - `TcpListener::bind` leaves the kernel defaults.
///
///      The main benefit is a fixed limit on kernel memory for each connection. The cost
///      is a limit on how fast each connection can send.
///
///      ## What the send buffer holds
///
///      Configuring `SO_SNDBUF` sets an upper bound on memory and reduces the amount of
///      memory used by slow readers. `SO_SNDBUF` limits the kernel memory for data
///      written to the socket that the peer has not acknowledged yet. The kernel keeps
///      these bytes in case it needs to retransmit them.
///
///      The downside is that it can impact throughput. The data in flight cannot exceed
///      the send buffer:
///
///      | RTT                        | Approximate maximum per connection |
///      | -------------------------- | ---------------------------------- |
///      | 1 ms (inside the cluster)  | 8 to 16 MB/s                       |
///      | 20 ms (same region)        | 400 to 800 KB/s                    |
///      | 100 ms (another continent) | 80 to 160 KB/s                     |
///
///      Inside the cluster, this is probably ok (as our consumers are frontend, this
///      doesn't impact us reading from postgres which would cause problems).
///
///      For large downloads to clients far away, this could cause issues, hence noting
///      it here.
fn listen_with_backlog(addr: SocketAddr, backlog: u32) -> io::Result<TcpListener> {
    let socket = if addr.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    // Allow a restarted server to bind while old connections remain in TIME_WAIT.
    // On Windows, this option lets a second process take over the port, so skip it there.
    #[cfg(not(windows))]
    socket.set_reuseaddr(true)?;
    // Set before `listen`: an accepted connection has the buffer sizes of its listener.
    socket.set_send_buffer_size(SOCKET_BUFFER_BYTES)?;
    socket.set_recv_buffer_size(SOCKET_BUFFER_BYTES)?;
    socket.bind(addr)?;
    socket.listen(backlog)
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;

    /// Port `0` asks the operating system for a free port.
    const ANY_LOCAL_PORT: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

    const ANY_LOCAL_PORTS: SocketAddrs = SocketAddrs {
        api: ANY_LOCAL_PORT,
        probes: ANY_LOCAL_PORT,
    };

    #[tokio::test]
    async fn bind_reports_the_assigned_ports() {
        let listeners = Listeners::bind(ANY_LOCAL_PORTS, Limits::default())
            .await
            .unwrap();
        let SocketAddrs { api, probes } = listeners.local_addrs();
        assert_ne!(api.port(), 0);
        assert_ne!(probes.port(), 0);
        assert_ne!(api, probes);
    }

    #[tokio::test]
    async fn bind_works_on_ipv6() {
        let any: SocketAddr = "[::1]:0".parse().unwrap();
        let addrs = SocketAddrs {
            api: any,
            probes: any,
        };
        // A machine without IPv6 cannot bind, and that is not a failure here.
        if let Ok(listeners) = Listeners::bind(addrs, Limits::default()).await {
            assert!(listeners.local_addrs().api.is_ipv6());
        }
    }

    #[tokio::test]
    async fn bind_fails_on_an_address_in_use() {
        let first = Listeners::bind(ANY_LOCAL_PORTS, Limits::default())
            .await
            .unwrap();
        let SocketAddrs { api, probes } = first.local_addrs();
        for taken in [api, probes] {
            let as_api = SocketAddrs {
                api: taken,
                ..ANY_LOCAL_PORTS
            };
            let as_probes = SocketAddrs {
                probes: taken,
                ..ANY_LOCAL_PORTS
            };
            for addrs in [as_api, as_probes] {
                let error = Listeners::bind(addrs, Limits::default()).await.unwrap_err();
                assert!(
                    matches!(error, BindError::Listen { addr, .. } if addr == taken),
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
            max_connections: std::num::NonZeroUsize::MAX,
            ..Limits::default()
        };
        let error = Listeners::bind(ANY_LOCAL_PORTS, limits).await.unwrap_err();
        assert!(
            matches!(error, BindError::DescriptorLimit { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("ulimit -n"), "{error}");
    }
}
