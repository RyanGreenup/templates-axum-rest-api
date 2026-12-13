# Axum Skeleton

An axum learning project: an HTTP service that keeps a registry of users in memory.

## Usage

```sh
cargo run -- --help
cargo run -- serve                 # API on http://127.0.0.1:3000, probes on :3001
cargo run -- serve --port 0        # the operating system selects the port
cargo run -- -v serve              # debug log on stderr
```

The server prints its address to stdout and logs each request to stderr.

`GET /openapi.json` returns the OpenAPI document of the API:

```sh
curl http://127.0.0.1:3000/openapi.json
```

## Limits

The listener has no TLS and expects a load balancer or proxy in front. TLS,
limits per client and defence against slow clients belong there.

Each connection speaks HTTP/1. HTTP/2 and WebSocket are not supported.
Each flag of `serve` falls back to an environment variable.

| Flag | Variable | Default | Effect |
|------|----------|---------|--------|
| `--host` | `AXUM_SKELETON_HOST` | `127.0.0.1` | Address to listen on. |
| `--port` | `AXUM_SKELETON_PORT` | `3000` | Port of the API. |
| `--probe-port` | `AXUM_SKELETON_PROBE_PORT` | `3001` | Port of the probes and the metrics, on the same address. Keep it away from clients. |
| `--max-connections` | `AXUM_SKELETON_MAX_CONNECTIONS` | `1000` | Connections open at once. The rest wait in the queue of the socket. They need file descriptors: when the soft limit (`ulimit -Sn`) is too low, the server raises it to twice what they need and at least 65536, but not above the hard limit (`ulimit -Hn`). It does not start if the hard limit has no room for them. Set it well above the most connections the load balancer keeps open. |
| `--max-requests` | `AXUM_SKELETON_MAX_REQUESTS` | `500` | Requests in progress at once on the whole server. One over it gets `503` at once and is not started. Set it to what the handlers and the resources behind them can do at once. |
| `--backlog` | `AXUM_SKELETON_BACKLOG` | `128` | Connections that can wait in the queue of the socket. Keep it small, see below. The kernel lowers a larger number to `net.core.somaxconn`. |
| `--header-read-timeout` | `AXUM_SKELETON_HEADER_READ_TIMEOUT` | `75` s | Time to receive the headers of each request. It is also the longest idle time of a keep-alive connection, so set it above the idle timeout of the proxy. |
| `--request-timeout` | `AXUM_SKELETON_REQUEST_TIMEOUT` | `10` s | Time a handler has to answer. After it the client gets `503`. |
| `--shutdown-delay` | `AXUM_SKELETON_SHUTDOWN_DELAY` | `5` s | Time the readiness probe fails before the server stops accepting. Set it above the time the load balancer needs to stop using this server: its probe interval times its failure threshold, plus the time to deregister. Use `0` in development. |
| `--shutdown-timeout` | `AXUM_SKELETON_SHUTDOWN_TIMEOUT` | `20` s | Time open connections have to finish after the server stops accepting. Set it above the request timeout. |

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
| `GET /metrics` | `http_server_connections_open` and `http_server_connections_limit` | A Prometheus scrape target. |

On the API port a probe would wait behind `--max-connections` like any other
client. A busy server would then fail its liveness probe and be restarted, and
the servers that remain would take its load and fill in turn. Idle keep-alive
connections of the load balancer count toward the cap too, so it can fill with
no request in progress.

The metrics tell a full server from a slow one. When `http_server_connections_open`
stays at `http_server_connections_limit`, the cap is the bottleneck: raise it or add
servers. When requests are slow and the count is far below the limit, the
handlers are.

The probes and the metrics are not logged.

`axum-skeleton ready` asks `/readyz` of a running server and exits with `0` on a
`200`. It reads `AXUM_SKELETON_HOST` and `AXUM_SKELETON_PROBE_PORT` like `serve` does, and
asks an address such as `0.0.0.0` on loopback. It is the health check of the
container image, which has no `curl`.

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

## Container

```sh
docker compose up --build --wait   # start, and wait for the health check
curl http://127.0.0.1:3000/v1/users
docker compose down
```

The `Dockerfile` builds a static binary and puts it on `scratch`: the image
holds that one file, and runs it as user `10001` with a read-only root file
system. `docker-compose.yml` publishes the API on `127.0.0.1:3000` and keeps
the probe port inside the Compose network.

One setting of the container matters to the server, and `docker-compose.yml`
has it. With a plain `docker run`, pass it yourself:

```sh
docker run --rm -p 127.0.0.1:3000:3000 --stop-timeout 30 axum-skeleton:local
```

Docker kills a container 10 seconds after `SIGTERM`, and the shutdown takes up
to 26 seconds with the default limits.

The image sets `AXUM_SKELETON_HOST=0.0.0.0`. Publish port 3000 only.

## Kubernetes

```sh
just docker-build
kubectl apply -k deploy/k8s
kubectl -n axum-skeleton rollout status deployment/axum-skeleton
```

`deploy/k8s` is a kustomize directory:

| File | Holds |
|------|-------|
| `namespace.yaml` | The `axum-skeleton` namespace, under the `restricted` Pod Security Standard: enforced at a pinned version, audited and warned at the latest. |
| `serviceaccount.yaml` | An account of its own for the pod, with no token mounted. |
| `deployment.yaml` | One pod: non-root, read-only root file system, no capabilities, the default seccomp profile, requests and limits, and the three probes on the probe port. |
| `service.yaml` | The API on port 80. The probe port gets no Service. |
| `networkpolicy.yaml` | Other pods reach the API port only, and the pod reaches nothing. |
| `kustomization.yaml` | The recommended `app.kubernetes.io/*` labels on every object, and the image tag. |

Two things to know before you change it:

- It runs one replica, because the users are in the memory of the process.
  So it has no PodDisruptionBudget, autoscaler or topology spread.
- The image name is `axum-skeleton:local`, which a node must already hold. For a
  cluster that pulls, set the registry and a digest under `images` in an
  overlay.

`just k8s-test` starts k3s in a container with
[@testcontainers/k3s](https://node.testcontainers.org/modules/k3s/), loads the
image, applies `deploy/k8s` and asserts that the pod becomes ready and answers
`/readyz`, that the Service serves the API, that the namespace rejects a
privileged pod, and that another pod reaches the API but not the probe port.
The test is in `tests/k8s` and needs Docker.

## AWS (OpenTofu)

`deploy/tofu` runs the image on ECS Fargate behind a public Application Load
Balancer. Nothing applies it: it is here to be ready, and `just tofu-check`
keeps it valid.

```sh
cd deploy/tofu
cp terraform.tfvars.example terraform.tfvars   # then fill in
tofu init -backend-config=backend.hcl          # the state bucket, see below
tofu apply
```

It makes the cluster, the load balancer, the certificate, the host name, the
service and an ECR repository. It does not make the VPC, its two public
subnets or the Route 53 hosted zone: those exist already and come in as
variables. `backend.hcl` names the S3 bucket of the state (`bucket`, `region`,
`use_lockfile = true`) and stays out of the repository, like
`terraform.tfvars`.

| File | Holds |
|------|-------|
| `main.tf` | The provider, the platform (cluster and load balancer) and the service, with the settings the server needs. |
| `dns.tf` | The certificate, its validation record and the alias record of the host name. |
| `variables.tf`, `outputs.tf` | What differs between deployments, and what a release needs to know. |
| `tests/plan.tftest.hcl` | Plans the whole stack against a mocked AWS provider. |
| `modules/` | Copies of the two modules the stack is made of, see `modules/README.md`. |

Four things to know before you change it:

- The first apply starts a service whose image does not exist yet. Push the
  image to the repository in the `repository_url` output with the tag
  `bootstrap`, or set the `image` variable to one that exists. After that a
  release registers each new image as a task definition revision, and
  OpenTofu does not roll it back.
- It runs one task, for the same reason Kubernetes runs one replica.
- The load balancer checks `/readyz` on the probe port, and no listener rule
  leads there. Its idle timeout is 60 seconds, below
  `AXUM_SKELETON_HEADER_READ_TIMEOUT`.
- It keeps the default of 1000 connections: Fargate gives a task 65535 file
  descriptors.

`just tofu-check` formats, validates and runs the tests of the root and of
each module. It needs no AWS credentials and makes nothing. `just docker-lint`
scans the same files with trivy, and `.trivyignore` lists the two findings
that are as intended.

## AWS (CDK)

`deploy/cdk` is the same deployment as `deploy/tofu`, written in TypeScript
with the AWS CDK: one Fargate task behind a public Application Load Balancer,
with a certificate, a host name and an ECR repository. Use one of the two, not
both: they give their resources the same names. Nothing applies it either, and
`just cdk-check` keeps it valid.

```sh
cd deploy/cdk
bun install --frozen-lockfile
cp cdk.context.example.json cdk.context.json   # then fill in
bun --bun run cdk bootstrap                    # once per account and region
bun --bun run cdk deploy
```

The VPC and the Route 53 hosted zone exist already. The stack looks them up,
by `vpcId` and by `zoneName`, so `cdk synth` and `cdk deploy` need AWS
credentials. The lookups write what they find to `cdk.context.json`, which
git ignores.

| File | Holds |
|------|-------|
| `bin/axum-skeleton.ts` | The app: reads the context values and makes the stack. |
| `lib/axum-skeleton-stack.ts` | The stack, with the settings the server needs and the reason for each. |
| `test/axum-skeleton-stack.test.ts` | Synthesizes the stack with placeholder lookups and asserts on the template. |
| `cdk.json` | How the CDK starts the app, and the default `name`. |

What the two have in common is in "AWS (OpenTofu)" above: one task, the health
check on the probe port, the idle timeout, the connection limit. Three things
differ:

- CloudFormation owns the task definition. A release changes the `imageTag`
  context value (or `image`) and runs `cdk deploy`. A revision registered
  outside the CDK is replaced by the next deployment.
- The first `cdk deploy` waits for a healthy task, and the repository is
  empty until the stack exists. Deploy with `-c image=...` first, or push the
  `bootstrap` tag while the deployment waits.
- The public subnets are the ones the VPC lookup finds, not a list you pass.

`just cdk-check` typechecks the package and runs the tests. It needs no AWS
credentials and makes nothing.

## Migrating from `axum-1`

The project was named `axum-1`. The rename changes every name that a
deployment uses, and nothing moves a deployment to the new names for you:

- **Environment variables.** `AXUM_1_*` is now `AXUM_SKELETON_*`. The server
  ignores the old names without a warning, so rename them in every overlay,
  task definition and compose file.
- **Binary and image.** Both are `axum-skeleton`. Change the health check
  command of a container that calls the binary.
- **Kubernetes.** The namespace and every resource are named `axum-skeleton`.
  `kubectl apply -k deploy/k8s` makes a second deployment next to the old one.
  Move the clients, then delete the `axum-1` namespace.
- **OpenTofu.** The state key is `axum-skeleton/terraform.tfstate` and the
  default of `name` is `axum-skeleton`. Against the bucket of a live `axum-1`
  stack, `tofu apply` finds no state and plans a second cluster and load
  balancer. Either run `tofu destroy` from a checkout before the rename and
  apply again, or keep the old stack: copy the state object to the new key,
  set `name = "axum-1"`, and read the plan before you apply it.
- **CDK.** The stack is `AxumSkeleton`, so `cdk deploy` makes a new stack.
  Run `cdk destroy` on `Axum1` from a checkout before the rename.

## API

| Request | Success | Errors |
|---------|---------|--------|
| `POST /v1/users` with `{"name": "Ada"}` | `201`, the user, and a `Location` header | `400` malformed JSON, `413` body too large, `415` no JSON content type, `422` missing or unknown field, wrong type or invalid name, `507` registry full |
| `GET /v1/users`, with `?limit=` and `?after=` if needed | `200` and `{"users": [...], "next": ...}`: one page, oldest first | `400` `limit` out of range or malformed `after` |
| `GET /v1/users/{id}` | `200` and the user | `400` malformed id, `404` unknown id |

An error body has the form `{"error": "<message>"}`. A wrong method on a
known path gives `405`, and an unknown path gives `404`.

A name must not be blank, must not start or end with white space, must not
contain control characters, and has at most 64 characters. The registry holds at most
10,000 users. A request body has at most 4 KiB.

The list comes in pages of at most 50 users, and `limit` asks for fewer.
`next` is the id of the last user of the page, or `null` on the last page. To
read every user, repeat the request with `after` set to that `next` until it is
`null`.

The body limit and the page size are small on purpose. The server holds a
request body and a response in memory while a client is slow, so these two
bound the memory that the clients can make it use. See the memory budget in
`deploy/k8s/deployment.yaml`.

```sh
curl -i localhost:3000/v1/users -H 'content-type: application/json' -d '{"name":"Ada"}'
curl localhost:3000/v1/users
curl 'localhost:3000/v1/users?limit=10&after=<the next of the last page>'
```

`GET /openapi.json` returns the OpenAPI document. It has no version prefix,
because it describes every version.

### Design decisions

- **The paths start with `/v1`.** A change that breaks clients goes under
  `/v2`, next to the old routes.
- **`app()` takes no arguments.** It builds its own in-memory registry, and
  nothing in the application is configurable yet. An argument now would be a
  guess at what a real store needs. When the first store or setting arrives,
  `app` takes it as an argument, and the `cli` crate, its only caller, passes
  it in.
- **A full registry answers `507 Insufficient Storage`.** `503` is what the
  server answers when it sheds load, where a retry helps, and a full registry
  stays full until a restart. `409` says the request conflicts with the
  resource, and the request is valid. A client that does not know `507`
  treats it as `500`. It is a `5xx` on purpose: the server logs it as an
  error and a load balancer counts it as one. A full registry refuses the
  valid requests of every client, and that is an outage of the writes that
  an operator must see.

Install the binary with `cargo install --path crates/cli`. Shell completions:

```sh
axum-skeleton completions bash > ~/.local/share/bash-completion/completions/axum-skeleton
```

## Layout

| Path | Holds |
|------|-------|
| `crates/cli/` | The `axum-skeleton` binary. Parses arguments, owns the async runtime, hands the application to the server, prints the result. |
| `crates/axum_skeleton/` | The application: the `/v1/users` API as a plain axum `Router`, testable without a socket. |
| `crates/http_server/` | How a `Router` is served: `Listeners::bind` and `serve`, which stand in for `TcpListener::bind` and `axum::serve` and add the limits, the probes and the graceful shutdown. |
| `crates/axum_openapi_spec_generator/` | Work in progress: an OpenAPI document from the handler types of an axum router. Nothing uses it yet; its README says what it does and what is left. |
| `crates/workspace_checks/` | Tests that enforce the workspace rules listed below. |
| `Dockerfile`, `.dockerignore` | The container image of the API. The build context is an allow list. |
| `docker-compose.yml` | Runs the image with the settings the server needs. |
| `deploy/k8s/` | The Kubernetes manifests of the API. |
| `tests/k8s/` | A TypeScript test that deploys `deploy/k8s` to k3s in a container. |
| `deploy/tofu/` | The OpenTofu stack that runs the API on AWS Fargate, and the two modules it uses. |
| `deploy/cdk/` | The same deployment as a CDK app in TypeScript, with its tests. |
| `.hadolint.yaml`, `trivy.yaml`, `.trivyignore`, `.dockleignore`, `mise.toml` | The configuration and the pinned versions of the image linters, of OpenTofu and of bun. |
| `.github/workflows/ci.yml` | Runs `just check` and `just test` on each pull request. |
| `.github/workflows/docker.yml` | Runs `just docker-lint`, `just docker-scan`, `just k8s-test`, `just tofu-check` and `just cdk-check` on each pull request and once a week. |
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

The container recipes need Docker and [mise](https://mise.jdx.dev), which
installs the versions of hadolint, trivy, dockle and bun that `mise.toml` pins:

```sh
just docker-build # build the image as axum-skeleton:local
just docker-lint  # hadolint, then trivy on the Dockerfile, the manifests and the lockfiles
just docker-scan  # build the image, then trivy and dockle on it
just k8s-test     # deploy deploy/k8s to k3s in a container and assert that it answers
```

When `rust-toolchain.toml` changes, change the `FROM` line and
`RUSTUP_TOOLCHAIN` in the `Dockerfile` too. The image build fails until they
agree.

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

Modules named `domain`, `service` and `adapter` (innermost to outermost) may
only import their own layer or a lower one. A layer can sit at the crate root
or inside a feature module, and modules with other names are not checked.

`crates/axum_skeleton` is split by feature. Each feature holds its own layers and
shows the rest of the crate only its routes:

| Module | Holds |
|--------|-------|
| `lib.rs` | `app()`, which merges the routes of each feature and adds the fallback. |
| `users` | The user registry. Exposes only `users::routes()`. |
| `users::domain` | `User`, `UserId` and `UserName`, with the validation of a name. |
| `users::service` | `Users`, the registry and its operations. |
| `users::adapter` | The `/v1/users` handlers and their request bodies. |
| `http` | What the features share: `ApiError`, the extractors and the fallback. |

To add a resource, add a module next to `users` with the same three layers and
merge its `routes()` in `app()`.

The check reads source text: it sees every `crate::` and
`super::` path, but not a re-export through the crate root or a macro.

## Serving

`crates/cli/src/main.rs` reads like the `main` of an axum example:

```rust
let app = axum_skeleton::app();

let listeners = Listeners::bind(args.addrs(), args.limits()).await?;
serve(listeners, app)
    .with_graceful_shutdown(shutdown_signal())
    .await;
```

The application cannot opt out of what `http_server` adds, because the crate
has no other way to serve a router:

- `serve` wraps every route in the request policy and builds the probe router
  itself.
- The result of `serve` cannot be awaited before `with_graceful_shutdown`.
- `SocketAddrs` names the API address and the probe address, so the two cannot
  be swapped by position.

In `crates/http_server` the modules are:

| Module | Holds |
|--------|-------|
| `limits` | `Limits`, and the fixed limits of the probe listener. |
| `listeners` | `Listeners::bind`, which checks the file descriptor limit and binds both sockets. |
| `serve` | `serve`, and the order of the shutdown. |
| `connections` | The accept loop of one socket, its connection cap and its drain. |
| `protection` | The request policy: log line, panic to `500`, load shedding, timeout, `Connection: close`. |
| `probes` | The `/livez`, `/readyz` and `/metrics` router. |
| `readiness` | The one-way switch that `/readyz` and the request policy read. |
| `shutdown_signal` | Ctrl+C and `SIGTERM`. |
| `ready_check` | `check_ready`, the client of `/readyz` behind `axum-skeleton ready`. |
