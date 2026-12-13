//! Define command-line arguments.

use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::{NonZeroUsize, ParseIntError};
use std::time::Duration;

use clap::{ArgAction, Args, Parser, Subcommand};
use clap_complete::Shell;
use http_server::{Limits, SocketAddrs};

// Share the probe address defaults so `serve` and `ready` agree.
const HOST_VARIABLE: &str = "AXUM_SKELETON_HOST";
const DEFAULT_HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const PROBE_PORT_VARIABLE: &str = "AXUM_SKELETON_PROBE_PORT";
const DEFAULT_PROBE_PORT: u16 = 3001;

/// Run the HTTP API or check its readiness
#[derive(Debug, Parser)]
#[command(version, arg_required_else_help = true)]
pub(crate) struct Cli {
    /// Log to stderr at debug (-v) or trace (-vv) level
    #[arg(short, long, action = ArgAction::Count, global = true)]
    pub(crate) verbose: u8,

    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Run the HTTP server until Ctrl+C or SIGTERM
    #[command(defer(with_environment_help))]
    Serve(Serve),
    /// Check /readyz and exit with 0 on success
    ///
    /// If the server is unreachable or not ready, the check exits with 1.
    /// The check uses the same environment variables as serve.
    #[command(defer(with_environment_help), verbatim_doc_comment)]
    Ready(Ready),
    /// Print shell completions to stdout
    #[command(hide = true)]
    Completions {
        /// Shell for completions
        shell: Shell,
    },
}

// Keep -h compact and derive the --help table from the parser's bindings.
fn with_environment_help(command: clap::Command) -> clap::Command {
    let bindings = || {
        command
            .get_arguments()
            .filter_map(|arg| arg.get_long().zip(arg.get_env()))
    };
    let width = bindings().map(|(flag, _)| flag.len()).max().unwrap_or(0);
    let mut help = String::from(
        "Environment:\n  Flags override environment variables. Unset variables use the defaults.\n",
    );
    for (flag, variable) in bindings() {
        write!(help, "\n  --{flag:width$}  {}", variable.display())
            .expect("writing to a String cannot fail");
    }
    command
        .mut_args(|arg| arg.hide_env(true))
        .after_long_help(help)
}

/// Define server options.
///
/// Each flag falls back to its environment variable, then to its default.
#[derive(Debug, Args)]
pub(crate) struct Serve {
    /// API and probe IP
    #[arg(
        long,
        help_heading = "Network",
        value_name = "IP",
        env = HOST_VARIABLE,
        default_value_t = DEFAULT_HOST
    )]
    host: IpAddr,

    /// API port (0 for auto)
    ///
    /// Use 0 to let the operating system choose a free port.
    #[arg(
        short,
        long,
        help_heading = "Network",
        env = "AXUM_SKELETON_PORT",
        default_value_t = 3000
    )]
    port: u16,

    /// Keep this port private
    ///
    /// This port serves /livez, /readyz and /metrics on the API address.
    #[arg(
        long,
        help_heading = "Network",
        value_name = "PORT",
        env = PROBE_PORT_VARIABLE,
        default_value_t = DEFAULT_PROBE_PORT
    )]
    probe_port: u16,

    /// Max open connections
    ///
    /// At this limit, new connections wait in the socket queue.
    #[arg(
        long,
        help_heading = "API limits",
        env = "AXUM_SKELETON_MAX_CONNECTIONS",
        value_name = "COUNT",
        default_value = "1000"
    )]
    max_connections: NonZeroUsize,

    /// Max concurrent requests
    ///
    /// The server immediately returns HTTP 503 for excess requests.
    #[arg(
        long,
        help_heading = "API limits",
        env = "AXUM_SKELETON_MAX_REQUESTS",
        value_name = "COUNT",
        default_value = "500"
    )]
    max_requests: NonZeroUsize,

    /// Max queued connections
    ///
    /// The kernel caps the socket queue at its own limit.
    #[arg(
        long,
        help_heading = "API limits",
        env = "AXUM_SKELETON_BACKLOG",
        value_name = "COUNT",
        default_value_t = 128
    )]
    backlog: u32,

    /// Header and idle timeout
    ///
    /// The timer covers both idle time and the next request's headers.
    /// Set it above the proxy idle timeout.
    #[arg(
        long,
        help_heading = "API timeouts",
        verbatim_doc_comment,
        env = "AXUM_SKELETON_HEADER_READ_TIMEOUT",
        value_name = "SECONDS",
        value_parser = seconds,
        default_value = "75"
    )]
    header_read_timeout: Duration,

    /// Handler response timeout
    ///
    /// If the handler takes longer, the server returns HTTP 503.
    #[arg(
        long,
        help_heading = "API timeouts",
        env = "AXUM_SKELETON_REQUEST_TIMEOUT",
        value_name = "SECONDS",
        value_parser = seconds,
        default_value = "10"
    )]
    request_timeout: Duration,

    /// Delay before draining
    ///
    /// During the delay, /readyz fails but the API accepts connections.
    /// In development, use 0 to skip the delay.
    #[arg(
        long,
        help_heading = "Shutdown",
        verbatim_doc_comment,
        env = "AXUM_SKELETON_SHUTDOWN_DELAY",
        value_name = "SECONDS",
        value_parser = seconds,
        default_value = "5"
    )]
    shutdown_delay: Duration,

    /// Time to finish requests
    ///
    /// This timeout starts when the server stops accepting connections.
    /// Set it above --request-timeout.
    #[arg(
        long,
        help_heading = "Shutdown",
        verbatim_doc_comment,
        env = "AXUM_SKELETON_SHUTDOWN_TIMEOUT",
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

/// Define readiness options.
///
/// These options use the same address variables as `serve`.
/// A health check in the server environment needs no arguments.
#[derive(Debug, Args)]
pub(crate) struct Ready {
    /// Server IP address
    ///
    /// For 0.0.0.0 or ::, the check uses the local loopback address.
    #[arg(
        long,
        value_name = "IP",
        env = HOST_VARIABLE,
        default_value_t = DEFAULT_HOST
    )]
    host: IpAddr,

    /// Port for /readyz
    #[arg(
        long,
        value_name = "PORT",
        env = PROBE_PORT_VARIABLE,
        default_value_t = DEFAULT_PROBE_PORT
    )]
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
        let cli = Cli::try_parse_from(["axum-skeleton", "serve"]).unwrap();
        let Command::Serve(serve) = cli.command else {
            panic!("not the serve command");
        };
        assert_eq!(serve.limits(), Limits::default());
    }

    #[test]
    fn the_limit_flags_set_the_limits() {
        let cli = Cli::try_parse_from([
            "axum-skeleton",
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
            "axum-skeleton",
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
        let Command::Serve(serve) = Cli::try_parse_from(["axum-skeleton", "serve"])
            .unwrap()
            .command
        else {
            panic!("not the serve command");
        };
        let Command::Ready(ready) = Cli::try_parse_from(["axum-skeleton", "ready"])
            .unwrap()
            .command
        else {
            panic!("not the ready command");
        };
        assert_eq!(ready.probes(), serve.addrs().probes);
    }

    #[test]
    fn ready_asks_the_probe_port_of_the_host() {
        let cli = Cli::try_parse_from(["axum-skeleton", "ready", "--host=::", "--probe-port=9000"])
            .unwrap();
        let Command::Ready(ready) = cli.command else {
            panic!("not the ready command");
        };
        assert_eq!(ready.probes(), "[::]:9000".parse().unwrap());
    }
}
