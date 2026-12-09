//! Command line definition.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::{NonZeroUsize, ParseIntError};
use std::time::Duration;

use clap::{ArgAction, Args, Parser, Subcommand};
use clap_complete::Shell;
use http_server::{Limits, SocketAddrs};

// `serve` listens on the probe address and `ready` asks it. Both take it from
// these, so that the two commands cannot come to disagree.
const HOST_VARIABLE: &str = "AXUM_1_HOST";
const DEFAULT_HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const PROBE_PORT_VARIABLE: &str = "AXUM_1_PROBE_PORT";
const DEFAULT_PROBE_PORT: u16 = 3001;

#[derive(Debug, Parser)]
#[command(version, about, arg_required_else_help = true)]
pub(crate) struct Cli {
    /// Log more to stderr (-v for debug, -vv for trace)
    #[arg(short, long, action = ArgAction::Count, global = true)]
    pub(crate) verbose: u8,

    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Start the HTTP server and run it until Ctrl+C or SIGTERM
    Serve(Serve),
    /// Ask a running server if it is ready, and exit with 0 if it is
    Ready(Ready),
    /// Print shell completions to stdout
    #[command(hide = true)]
    Completions {
        /// Shell to generate completions for
        shell: Shell,
    },
}

/// Each flag falls back to its environment variable, then to its default.
#[derive(Debug, Args)]
pub(crate) struct Serve {
    /// Address to listen on
    #[arg(long, env = HOST_VARIABLE, default_value_t = DEFAULT_HOST)]
    host: IpAddr,

    /// Port to listen on, 0 lets the operating system select one
    #[arg(short, long, env = "AXUM_1_PORT", default_value_t = 3000)]
    port: u16,

    /// Port for /livez, /readyz and /metrics, on the same address. Keep it
    /// away from clients
    #[arg(long, env = PROBE_PORT_VARIABLE, default_value_t = DEFAULT_PROBE_PORT)]
    probe_port: u16,

    /// Connections open at once, the rest wait in the queue of the socket
    #[arg(
        long,
        env = "AXUM_1_MAX_CONNECTIONS",
        value_name = "COUNT",
        default_value = "1000"
    )]
    max_connections: NonZeroUsize,

    /// Requests in progress at once on the whole server, one over it gets
    /// a 503 at once
    #[arg(
        long,
        env = "AXUM_1_MAX_REQUESTS",
        value_name = "COUNT",
        default_value = "500"
    )]
    max_requests: NonZeroUsize,

    /// Connections that can wait in the queue of the socket, the kernel
    /// lowers a larger number to its own maximum
    #[arg(
        long,
        env = "AXUM_1_BACKLOG",
        value_name = "COUNT",
        default_value_t = 128
    )]
    backlog: u32,

    /// Time to receive the headers of a request, and the longest idle time
    /// of a keep-alive connection. Set it above the idle timeout of the proxy
    #[arg(
        long,
        env = "AXUM_1_HEADER_READ_TIMEOUT",
        value_name = "SECONDS",
        value_parser = seconds,
        default_value = "75"
    )]
    header_read_timeout: Duration,

    /// Time a handler has to answer before the client gets a 503
    #[arg(
        long,
        env = "AXUM_1_REQUEST_TIMEOUT",
        value_name = "SECONDS",
        value_parser = seconds,
        default_value = "10"
    )]
    request_timeout: Duration,

    /// Time the readiness probe fails before the server stops accepting,
    /// 0 stops at once
    #[arg(
        long,
        env = "AXUM_1_SHUTDOWN_DELAY",
        value_name = "SECONDS",
        value_parser = seconds,
        default_value = "5"
    )]
    shutdown_delay: Duration,

    /// Time open connections have to finish after the server stops accepting
    #[arg(
        long,
        env = "AXUM_1_SHUTDOWN_TIMEOUT",
        value_name = "SECONDS",
        value_parser = seconds,
        default_value = "20"
    )]
    shutdown_timeout: Duration,
}

impl Serve {
    pub(crate) fn addrs(&self) -> SocketAddrs {
        SocketAddrs {
            api: SocketAddr::new(self.host, self.port),
            probes: SocketAddr::new(self.host, self.probe_port),
        }
    }

    pub(crate) fn limits(&self) -> Limits {
        Limits {
            max_connections: self.max_connections,
            max_requests: self.max_requests,
            backlog: self.backlog,
            header_read_timeout: self.header_read_timeout,
            request_timeout: self.request_timeout,
            shutdown_delay: self.shutdown_delay,
            shutdown_timeout: self.shutdown_timeout,
        }
    }
}

/// Readiness
///
/// Takes the address from the same variables as `serve`, this ensures health check
/// in the environment of the server doesn't need any arguments.
#[derive(Debug, Args)]
pub(crate) struct Ready {
    /// Address the server listens on, an unspecified one such as 0.0.0.0
    /// is asked on loopback
    #[arg(long, env = HOST_VARIABLE, default_value_t = DEFAULT_HOST)]
    host: IpAddr,

    /// Port of the probes of the server
    #[arg(long, env = PROBE_PORT_VARIABLE, default_value_t = DEFAULT_PROBE_PORT)]
    probe_port: u16,
}

impl Ready {
    pub(crate) fn probes(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.probe_port)
    }
}

fn seconds(text: &str) -> Result<Duration, ParseIntError> {
    text.parse().map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn verify_cli() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_flag_defaults_are_the_library_defaults() {
        let cli = Cli::try_parse_from(["axum-1", "serve"]).unwrap();
        let Command::Serve(serve) = cli.command else {
            panic!("not the serve command");
        };
        assert_eq!(serve.limits(), Limits::default());
    }

    #[test]
    fn the_limit_flags_set_the_limits() {
        let cli = Cli::try_parse_from([
            "axum-1",
            "serve",
            "--max-connections=7",
            "--max-requests=6",
            "--backlog=8",
            "--shutdown-delay=4",
            "--header-read-timeout=1",
            "--request-timeout=2",
            "--shutdown-timeout=3",
        ])
        .unwrap();
        let Command::Serve(serve) = cli.command else {
            panic!("not the serve command");
        };
        let expected = Limits {
            max_connections: NonZeroUsize::new(7).unwrap(),
            max_requests: NonZeroUsize::new(6).unwrap(),
            backlog: 8,
            header_read_timeout: Duration::from_secs(1),
            request_timeout: Duration::from_secs(2),
            shutdown_delay: Duration::from_secs(4),
            shutdown_timeout: Duration::from_secs(3),
        };
        assert_eq!(serve.limits(), expected);
    }

    #[test]
    fn the_probes_share_the_host_and_take_their_own_port() {
        let cli = Cli::try_parse_from([
            "axum-1",
            "serve",
            "--host=::1",
            "--port=8000",
            "--probe-port=9000",
        ])
        .unwrap();
        let Command::Serve(serve) = cli.command else {
            panic!("not the serve command");
        };
        let expected = SocketAddrs {
            api: "[::1]:8000".parse().unwrap(),
            probes: "[::1]:9000".parse().unwrap(),
        };
        assert_eq!(serve.addrs(), expected);
    }

    #[test]
    fn ready_asks_by_default_where_serve_listens_by_default() {
        let Command::Serve(serve) = Cli::try_parse_from(["axum-1", "serve"]).unwrap().command
        else {
            panic!("not the serve command");
        };
        let Command::Ready(ready) = Cli::try_parse_from(["axum-1", "ready"]).unwrap().command
        else {
            panic!("not the ready command");
        };
        assert_eq!(ready.probes(), serve.addrs().probes);
    }

    #[test]
    fn ready_asks_the_probe_port_of_the_host() {
        let cli =
            Cli::try_parse_from(["axum-1", "ready", "--host=::", "--probe-port=9000"]).unwrap();
        let Command::Ready(ready) = cli.command else {
            panic!("not the ready command");
        };
        assert_eq!(ready.probes(), "[::]:9000".parse().unwrap());
    }
}
