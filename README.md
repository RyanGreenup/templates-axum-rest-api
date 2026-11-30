# Axum 1

An axum learning project: an HTTP service that keeps a registry of users in memory.

## Usage

```sh
cargo run -- --help
cargo run -- serve                 # API on http://127.0.0.1:3000, probes on :3001
cargo run -- serve --port 0        # the operating system selects the port
cargo run -- -v serve              # debug log on stderr
```

The server prints its address to stdout and logs each request to stderr.

## Limits

The listener has no TLS and expects a load balancer or proxy in front. TLS,
limits per client and defence against slow clients belong there.

Each connection speaks HTTP/1. HTTP/2 and WebSocket are not supported.
Each flag of `serve` falls back to an environment variable.

| Flag | Variable | Default | Effect |
|------|----------|---------|--------|
| `--host` | `AXUM_1_HOST` | `127.0.0.1` | Address to listen on. |
| `--port` | `AXUM_1_PORT` | `3000` | Port of the API. |
| `--probe-port` | `AXUM_1_PROBE_PORT` | `3001` | Port of the probes and the metrics, on the same address. Keep it away from clients. |
| `--max-connections` | `AXUM_1_MAX_CONNECTIONS` | `1000` | Connections open at once. The rest wait in the queue of the socket. The server does not start if the file descriptor limit (`ulimit -n`) has no room for them. Set it well above the most connections the load balancer keeps open. |
| `--max-requests` | `AXUM_1_MAX_REQUESTS` | `500` | Requests in progress at once on the whole server. One over it gets `503` at once and is not started. Set it to what the handlers and the resources behind them can do at once. |
| `--backlog` | `AXUM_1_BACKLOG` | `128` | Connections that can wait in the queue of the socket. Keep it small, see below. The kernel lowers a larger number to `net.core.somaxconn`. |
| `--header-read-timeout` | `AXUM_1_HEADER_READ_TIMEOUT` | `75` s | Time to receive the headers of each request. It is also the longest idle time of a keep-alive connection, so set it above the idle timeout of the proxy. |
| `--request-timeout` | `AXUM_1_REQUEST_TIMEOUT` | `10` s | Time a handler has to answer. After it the client gets `503`. |
| `--shutdown-delay` | `AXUM_1_SHUTDOWN_DELAY` | `5` s | Time the readiness probe fails before the server stops accepting. Set it above the time the load balancer needs to stop using this server: its probe interval times its failure threshold, plus the time to deregister. Use `0` in development. |
| `--shutdown-timeout` | `AXUM_1_SHUTDOWN_TIMEOUT` | `20` s | Time open connections have to finish after the server stops accepting. Set it above the request timeout. |

A handler that panics gives `500` and the server carries on, unless the build
sets `panic = "abort"`.

### Too much work

Two limits bound the load, and they have different jobs:

- `--max-requests` is the one that handles too much work. A request over it
  is refused in microseconds with `503` and `{"error":"server is at
  capacity"}`. The load balancer can send it to another server, because it
  was not started.
- `--max-connections` guards file descriptors and memory. A connection over
  it waits in the queue of the socket, and that queue has no deadline. To the
  client such a connection is open: it sends its request and waits, and no
  connect timeout ends the wait. When the client gives up, its request stays
  in the queue, and the server later does the work for a client that is gone.
  A deep queue turns a short spike into a long one that way.

So keep `--backlog` small, and set `--max-connections` high enough that it is
reached only when something is wrong. The price of a small backlog is that a
burst of more new connections than that at one instant sees a few refused. Set
the response timeout of the load balancer too: it is the only deadline a
queued request has.

## Probes and shutdown

The probes are on a port of their own, with a small connection cap of their
own:

| Request | Answer | Use it as |
|---------|--------|-----------|
| `GET /livez` | `200` while the process answers | The liveness probe. A failure means: restart. |
| `GET /readyz` | `200`, or `503` after a shutdown signal | The readiness probe. A failure means: stop routing here. |
| `GET /metrics` | `axum_1_connections_open` and `axum_1_connections_limit` | A Prometheus scrape target. |

On the API port a probe would wait behind `--max-connections` like any other
client. A busy server would then fail its liveness probe and be restarted, and
the servers that remain would take its load and fill in turn. Idle keep-alive
connections of the load balancer count toward the cap too, so it can fill with
no request in progress.

The metrics tell a full server from a slow one. When `axum_1_connections_open`
stays at `axum_1_connections_limit`, the cap is the bottleneck: raise it or add
servers. When requests are slow and the count is far below the limit, the
handlers are.

The probes and the metrics are not logged.

On Ctrl+C or `SIGTERM` the server shuts down in four steps:

1. `/readyz` fails for the shutdown delay. The API still accepts and
   answers, so the load balancer stops routing here before a client is refused.
   Each HTTP/1 response has `Connection: close`, so the balancer gives up its
   connections one by one, and never in the middle of a request.
2. The API socket closes. Requests in progress finish, and idle connections
   close.
3. Every API connection is closed, or the shutdown timeout is over.
4. The probe socket closes and the process exits, after at most one more
   second. Until here `/livez` answers and `/readyz` fails, so the orchestrator
   sees a live server that drains.

The longest shutdown is the shutdown delay plus the shutdown timeout plus that
second: 26 seconds with the defaults. It must stay below the time the
orchestrator waits before it kills the process. In Kubernetes that is
`terminationGracePeriodSeconds`, 30 seconds by default.

An HTTP/1 connection that carries no request in the whole delay never sees
`Connection: close`. The server closes it in step 2, and a request that the
balancer sends on it at that instant is reset. A balancer does not retry a
request that is not safe to repeat, such as a `POST`. This is why the delay
must outlast the time the balancer needs to stop using the server, and not only
the time to see one failed probe.

## API

| Request | Success | Errors |
|---------|---------|--------|
| `POST /users` with `{"name": "Ada"}` | `201`, the user, and a `Location` header | `400` malformed JSON, `415` no JSON content type, `422` invalid name or unknown field |
| `GET /users` | `200` and every user, oldest first | |
| `GET /users/{id}` | `200` and the user | `400` malformed id, `404` unknown id |

An error body has the form `{"error": "<message>"}`.

```sh
curl -i localhost:3000/users -H 'content-type: application/json' -d '{"name":"Ada"}'
curl localhost:3000/users
```

Install the binary with `cargo install --path crates/cli`. Shell completions:

```sh
axum-1 completions bash > ~/.local/share/bash-completion/completions/axum-1
```

## Layout

| Path | Holds |
|------|-------|
| `crates/cli/` | The `axum-1` binary. Parses arguments, owns the async runtime, calls the library, prints the result. |
| `crates/axum_1/` | All logic, testable without a process. |
| `crates/workspace_checks/` | Tests that enforce the workspace rules listed below. |
| `.github/workflows/ci.yml` | Runs `just check` and `just test` on each pull request. |
| `docs/workspace-checklist.md` | The conventions this workspace follows. |

Shared versions, dependencies and lint levels live in the root `Cargo.toml`.
Members opt in with `<field>.workspace = true`.

## Development

Requires [just](https://github.com/casey/just), [cargo-nextest](https://nexte.st),
[cargo-deny](https://github.com/EmbarkStudios/cargo-deny) and, for `check-delta`,
[cargo-delta](https://github.com/tekian/cargo-delta). The toolchain is pinned in
`rust-toolchain.toml`; rustup installs it on first use.

```sh
just check        # fmt, cargo deny, clippy -D warnings, rustdoc -D warnings
just test         # nextest, then doctests
just check-test   # both; run this before every merge
just check-delta  # check-test, scoped to crates changed since main
just fix          # apply cargo fix and clippy --fix, then format
```

## Adding a crate

1. Create `crates/<name>/` with a manifest that inherits `version`, `edition`,
   `rust-version` and `publish` from the workspace, and sets `[lints] workspace = true`.
2. Add `tests/architecture.rs` that calls `workspace_checks::assert_layers_point_down`.
3. Register it in `[workspace.dependencies]` if other members depend on it.

`crates/workspace_checks/tests/workspace.rs` fails until steps 1 and 2 are done.

## Rules that the tests enforce

`just test` fails when one of these is false:

- The root manifest has no `default-members`, so a plain `cargo test` covers
  every member.
- Every member has `[lints] workspace = true`.
- Every member dependency has `workspace = true`.
- A member uses every entry in `[workspace.dependencies]`.
- The source of a member names every dependency that its manifest declares.
- Every member has `tests/architecture.rs`, and no module imports a higher layer.

## Layers

Inside a crate, modules named `domain`, `service`, `adapter` and `app` (innermost
to outermost) may only import their own layer or a lower one. Modules with other
names are not checked. In `crates/axum_1` they hold:

| Module | Holds |
|--------|-------|
| `domain` | `User`, `UserId` and `UserName`, with the validation of a name. |
| `service` | `Users`, the registry and its operations. |
| `adapter` | The API router with the `/users` handlers, the probe router, the extractors and the error responses. |
| `app` | `Server`, which binds the API socket and the probe socket, the listener that serves a router within `Limits`, and the shutdown signal. |

The check reads source text: it sees every `crate::` and
`super::` path, but not a re-export through the crate root or a macro.
