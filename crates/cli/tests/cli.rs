//! Test the compiled `axum-skeleton` binary end to end.

use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, ChildStdout, Command, Output, Stdio};

/// The name of the binary under test.
const NAME: &str = "axum-skeleton";

/// The path of the binary that Cargo builds before integration tests.
const BIN: &str = env!("CARGO_BIN_EXE_axum-skeleton");

/// Create a command without inherited `AXUM_SKELETON_*` variables.
///
/// These variables otherwise change flag defaults.
fn command() -> Command {
    let mut command = Command::new(BIN);
    for (name, _) in env::vars_os() {
        if name.to_string_lossy().starts_with("AXUM_SKELETON_") {
            command.env_remove(name);
        }
    }
    command
}

/// Create a command that sets its open-file limit with `ulimit <limit>`.
#[cfg(unix)]
fn under_descriptor_limit(limit: &str) -> Command {
    let binary = command();
    let mut shell = Command::new("sh");
    for (name, _) in binary.get_envs() {
        shell.env_remove(name);
    }
    shell
        .arg("-c")
        .arg(format!("ulimit {limit} && exec \"$0\" \"$@\""))
        .arg(binary.get_program());
    shell
}

fn cli(arguments: &[&str]) -> Output {
    command().args(arguments).output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

/// Manage a running `serve` command.
///
/// Dropping it stops the process, even if the test panics.
struct Serving {
    child: Child,
    /// Kept open: the server would fail to print to a closed pipe.
    _stdout: BufReader<ChildStdout>,
    /// The `host:port` of the API listener that the server printed.
    authority: String,
    /// The `host:port` of the probe listener that the server printed.
    probe_authority: String,
}

impl Serving {
    /// Start the server on OS-selected ports and wait for it to print its addresses.
    fn start() -> Self {
        Self::spawn(&mut command())
    }

    /// Start the server with the given open-file soft limit.
    ///
    /// The hard limit remains the test process's limit.
    #[cfg(unix)]
    fn start_with_soft_descriptor_limit(soft_limit: u32) -> Self {
        Self::spawn(&mut under_descriptor_limit(&format!("-S -n {soft_limit}")))
    }

    fn spawn(command: &mut Command) -> Self {
        let mut child = command
            .args(["serve", "--port", "0", "--probe-port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut printed = |prefix: &str| {
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            line.trim()
                .strip_prefix(prefix)
                .unwrap_or_else(|| panic!("expected {prefix:?}, got {line:?}"))
                .to_owned()
        };
        let authority = printed("listening on http://");
        let probe_authority = printed("probes on http://");
        Self {
            child,
            _stdout: stdout,
            authority,
            probe_authority,
        }
    }

    /// Send one HTTP/1.1 request to the API and return the whole response.
    fn request(&self, head: &str, body: &str) -> String {
        Self::exchange(&self.authority, head, body)
    }

    /// Send one `GET` to the probe listener and return the whole response.
    fn probe(&self, path: &str) -> String {
        Self::exchange(&self.probe_authority, &format!("GET {path}"), "")
    }

    fn exchange(authority: &str, head: &str, body: &str) -> String {
        let mut stream = TcpStream::connect(authority).unwrap();
        write!(
            stream,
            "{head} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            authority,
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        // Both calls fail only if the process is already gone.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn serve_answers_http_requests() {
    let server = Serving::start();

    let created = server.request("POST /v1/users", r#"{"name":"Ada"}"#);
    assert!(created.starts_with("HTTP/1.1 201 Created"), "{created}");

    let listed = server.request("GET /v1/users", "");
    assert!(listed.starts_with("HTTP/1.1 200 OK"), "{listed}");
    assert!(listed.contains(r#""name":"Ada""#), "{listed}");
}

#[test]
fn serve_answers_probes_on_their_own_port() {
    let server = Serving::start();
    assert_ne!(server.authority, server.probe_authority);

    let live = server.probe("/livez");
    assert!(live.starts_with("HTTP/1.1 200 OK"), "{live}");
    let ready = server.probe("/readyz");
    assert!(ready.starts_with("HTTP/1.1 200 OK"), "{ready}");
    let metrics = server.probe("/metrics");
    assert!(
        metrics.contains("http_server_connections_limit 1000"),
        "{metrics}"
    );

    let on_api = server.request("GET /livez", "");
    assert!(on_api.starts_with("HTTP/1.1 404"), "{on_api}");
}

#[test]
fn ready_succeeds_against_a_serving_server() {
    let server = Serving::start();
    let (host, port) = server.probe_authority.rsplit_once(':').unwrap();
    let output = cli(&["ready", "--host", host, "--probe-port", port]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).is_empty());
}

#[test]
fn ready_fails_when_no_server_listens() {
    // Bind and drop, so that the port is free and nothing listens on it.
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port().to_string();
    drop(free);
    let output = cli(&["ready", "--probe-port", &port]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr(&output);
    assert!(
        stderr.contains(&format!(
            "error: failed to ask the probe listener on 127.0.0.1:{port}"
        )),
        "{stderr}"
    );
}

#[test]
fn ready_takes_the_address_from_the_variables_of_serve() {
    let server = Serving::start();
    let (host, port) = server.probe_authority.rsplit_once(':').unwrap();
    let output = command()
        .arg("ready")
        .env("AXUM_SKELETON_HOST", host)
        .env("AXUM_SKELETON_PROBE_PORT", port)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
}

/// Check that the server starts under a common container soft limit.
///
/// A container runtime often sets a soft limit of 1024 and a much higher hard limit.
/// The default connection limit needs 1048 file descriptors.
#[cfg(unix)]
#[test]
fn serve_starts_with_its_defaults_under_a_soft_descriptor_limit_of_1024() {
    let server = Serving::start_with_soft_descriptor_limit(1024);

    let ready = server.probe("/readyz");
    assert!(ready.starts_with("HTTP/1.1 200 OK"), "{ready}");
    let metrics = server.probe("/metrics");
    assert!(
        metrics.contains("http_server_connections_limit 1000"),
        "{metrics}"
    );
}

/// Verify that the server rejects an insufficient hard limit.
///
/// The server cannot raise the hard limit. `ulimit -n` sets both limits.
#[cfg(unix)]
#[test]
fn serve_fails_under_a_hard_descriptor_limit_below_its_connection_limit() {
    let output = under_descriptor_limit("-n 1024")
        .args(["serve", "--port", "0", "--probe-port", "0"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).is_empty(), "{}", stdout(&output));
    let stderr = stderr(&output);
    assert!(
        stderr.contains(
            "error: the limit of 1000 connections needs 1048 file descriptors, \
             but the process can open only 1024"
        ),
        "{stderr}"
    );
}

#[test]
fn serve_fails_on_a_port_in_use() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let output = cli(&["serve", "--port", &port, "--probe-port", "0"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr(&output);
    assert!(
        stderr.contains(&format!("error: failed to listen on 127.0.0.1:{port}")),
        "{stderr}"
    );
    assert!(stderr.contains("caused by:"), "{stderr}");
}

#[test]
fn serve_rejects_a_port_that_is_not_a_number() {
    let output = cli(&["serve", "--port", "http"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("invalid value 'http'"));
}

#[test]
fn serve_rejects_a_connection_limit_of_zero() {
    let output = cli(&["serve", "--max-connections", "0"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("invalid value '0'"));
}

#[test]
fn no_arguments_prints_help_and_fails() {
    let output = cli(&[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains(&format!("Usage: {NAME}")));
}

#[test]
fn completions_name_the_binary() {
    let output = cli(&["completions", "bash"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains(NAME));
}
