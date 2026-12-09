//! Binds the API socket and the probe socket.

mod descriptor_limit;

use std::io;
use std::net::SocketAddr;

use thiserror::Error;
use tokio::net::{TcpListener, TcpSocket};

use self::descriptor_limit::ensure_descriptors_for;
use crate::limits::{Limits, PROBE_LIMITS};

/// One address for the clients and one for the probes.
///
/// The fields are named so that the two cannot be swapped by position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SocketAddrs {
    /// Takes the traffic of the clients.
    pub api: SocketAddr,
    /// Answers `/livez`, `/readyz` and `/metrics`. Do not route clients here.
    pub probes: SocketAddr,
}

/// An error that kept the listeners from binding.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum BindError {
    /// The address is in use, is not local, or needs a permission.
    #[error("failed to listen on {addr}")]
    Listen {
        /// The address that was requested.
        addr: SocketAddr,
        /// The error from the operating system.
        #[source]
        source: io::Error,
    },
    /// The socket is bound but does not report its address.
    #[error("failed to read the address of the listener")]
    LocalAddr(#[source] io::Error),
    /// The process cannot open as many connections as [`Limits::max_connections`] allows.
    ///
    /// A soft limit on open files that is too low is not this error: [`Listeners::bind`] raises
    /// it to the hard limit. This is a hard limit that is too low.
    ///
    /// Without this check the server would start, and then fail to accept at the moment of the
    /// highest load.
    #[error(
        "the limit of {max_connections} connections needs {needed} file descriptors \
         and the hard limit of the process is {available}; raise it (`ulimit -n`) \
         or lower the connection limit"
    )]
    DescriptorLimit {
        /// The connection limit that was requested.
        max_connections: usize,
        /// The descriptors that this many connections need.
        needed: u64,
        /// The limit on open file descriptors that the process cannot raise.
        available: u64,
    },
}

/// The bound API socket and probe socket, with the limits they will be served within.
///
/// Binding and serving are two separate steps so the caller can read the addresses in between.
/// This is useful when using port `0` (OS inferred port) across worktrees.
#[derive(Debug)]
pub struct Listeners {
    pub(crate) api: TcpListener,
    pub(crate) probes: TcpListener,
    pub(crate) limits: Limits,
    local_addrs: SocketAddrs,
}

impl Listeners {
    /// Binds both sockets, like `TcpListener::bind`.
    ///
    /// # Errors
    ///
    /// Returns [`BindError::DescriptorLimit`] if the process cannot open
    /// `limits.max_connections` connections, also after its soft limit on open files is raised
    /// to its hard limit, [`BindError::Listen`] if a socket cannot bind, and
    /// [`BindError::LocalAddr`] if a bound socket does not report its address.
    #[expect(
        clippy::unused_async,
        reason = "the sockets register with the Tokio runtime, and an async fn can only run inside one"
    )]
    pub async fn bind(addrs: SocketAddrs, limits: Limits) -> Result<Self, BindError> {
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

    /// The addresses that the sockets are bound to, with the ports that the operating system
    /// selected for port `0`.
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

/// `TcpListener::bind` does not take a backlog, so this builds the socket by hand.
fn listen_with_backlog(addr: SocketAddr, backlog: u32) -> io::Result<TcpListener> {
    let socket = if addr.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    // Lets a restarted server bind while connections of the old process are still in TIME_WAIT.
    // On Windows the option instead lets a second process take over the port, hence the guard.
    #[cfg(not(windows))]
    socket.set_reuseaddr(true)?;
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
