# syntax=docker/dockerfile:1.29@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183

# The image of the `axum-1` API. Build it from the repository root:
#
#   docker build -f Dockerfile --target runtime -t axum-1:local .
#
# The stages:
#
#   toolchain   the pinned compiler and cargo-chef
#   api-plan    the manifests and the lockfile, reduced to a build recipe
#   api-deps    every dependency, compiled; source edits do not rebuild this
#   api-build   the workspace source, compiled to one static binary
#   runtime     that binary on `scratch`, and nothing else
#
# The build needs no secret, and takes no build argument that reaches the
# binary. The server reads its configuration at run time, from the `AXUM_1_*`
# variables that README.md lists.

# The cargo-chef release. Source of truth: this line. Take new versions from
# https://crates.io/crates/cargo-chef.
ARG CARGO_CHEF_VERSION=0.1.78

# --- toolchain ---------------------------------------------------------------
# The Rust version. Source of truth: `channel` in rust-toolchain.toml. A step
# below fails the build when this tag and that file differ.
#
# Alpine, so the host target is `*-linux-musl`, and rustc links musl targets
# statically by default. The binary then runs on `scratch`, with no libc and
# no loader in the image. No dependency compiles C today. If one starts to,
# add `apk add --no-cache musl-dev` plus the library it needs here, and pin
# the package versions.
#
# The musl allocator is slower under many threads than the glibc one. If a
# profile shows the allocator, the fix is another allocator in the binary
# (for example mimalloc), and not a glibc runtime image.
FROM rust:1.97.1-alpine@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900 AS toolchain

ARG CARGO_CHEF_VERSION

# The profile settings are here, and not in Cargo.toml, so that they change
# only the image. `api-deps` and `api-build` must see the same values, or
# cargo compiles the dependencies twice.
#
# - `RUSTUP_TOOLCHAIN` holds rustup to the compiler of the image. Without it
#   a rust-toolchain.toml in the work directory can start a download.
# - `strip=symbols` removes the symbol table: a smaller binary, and a panic
#   still prints its message and location.
ENV RUSTUP_TOOLCHAIN=1.97.1 \
    CARGO_PROFILE_RELEASE_STRIP=symbols \
    CARGO_INCREMENTAL=0 \
    CARGO_TERM_COLOR=never

WORKDIR /repo

# A step that pipes fails when any command of the pipe fails. The stages
# built on this one inherit it.
SHELL ["/bin/ash", "-eo", "pipefail", "-c"]

# rust-toolchain.toml is mounted and never copied, so it cannot make rustup
# install a toolchain.
RUN --mount=type=bind,source=rust-toolchain.toml,target=/tmp/rust-toolchain.toml \
    pinned="$(sed -n 's/^channel = "\(.*\)"$/\1/p' /tmp/rust-toolchain.toml)" \
    && image="$(rustc --version | cut -d ' ' -f 2)" \
    && if [ "${pinned}" != "${image}" ]; then \
         echo "rust-toolchain.toml pins ${pinned:-nothing} and the base image has ${image}: update the FROM line and RUSTUP_TOOLCHAIN" >&2; \
         exit 1; \
       fi

# The registry cache holds downloaded crates only. It has one id per project
# and app, so that two projects on one builder do not wait on the same lock.
RUN --mount=type=cache,id=axum-1-api-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    cargo install --locked --version "${CARGO_CHEF_VERSION}" cargo-chef

# --- api-plan ----------------------------------------------------------------
# Reduces the workspace to recipe.json: the manifests, the lockfile and no
# source. The recipe changes only when a dependency does.
FROM toolchain AS api-plan

COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo chef prepare --recipe-path recipe.json

# --- api-deps ----------------------------------------------------------------
# Compiles the dependencies of the binary from the recipe alone. `--locked`
# fails the build if Cargo.lock does not match the manifests.
FROM toolchain AS api-deps

COPY --from=api-plan /repo/recipe.json recipe.json
RUN --mount=type=cache,id=axum-1-api-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    cargo chef cook --release --locked --package cli --bin axum-1

# --- api-build ---------------------------------------------------------------
FROM api-deps AS api-build

COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN --mount=type=cache,id=axum-1-api-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    cargo build --release --locked --package cli --bin axum-1

# `scratch` has no loader, so a binary that asks for one does not start there.
# Fail here, with a reason, and not at the first `docker run`.
RUN readelf --program-headers --wide target/release/axum-1 > /tmp/program-headers \
    && if grep -q 'Requesting program interpreter' /tmp/program-headers; then \
         echo "axum-1 is linked dynamically and cannot run on scratch" >&2; \
         exit 1; \
       fi \
    && target/release/axum-1 --version

# --- runtime -----------------------------------------------------------------
# `scratch`: the image holds one file. It has no shell, no package manager and
# no libc, so there is nothing to upgrade and nothing to scan but the binary.
# The server makes no outbound TLS connection and reads no time zone, so it
# needs no CA bundle and no tzdata. It writes no file, so no path is writable,
# and it runs with a read-only root file system.
FROM scratch AS runtime

LABEL org.opencontainers.image.title="axum-1" \
      org.opencontainers.image.description="An HTTP service that keeps a registry of users in memory" \
      org.opencontainers.image.source="https://github.com/ryangreenup/templates-axum-rest-api"

# Owned by root and not writable: the runtime user can run the binary and
# cannot replace it.
COPY --from=api-build --chmod=0555 /repo/target/release/axum-1 /usr/local/bin/axum-1

# Listen on every interface of the container. The default, 127.0.0.1, cannot
# be reached through a published port. Publish 3000 only: 3001 has the probes
# and the metrics, and must stay away from clients.
ENV AXUM_1_HOST=0.0.0.0 \
    AXUM_1_PORT=3000 \
    AXUM_1_PROBE_PORT=3001

EXPOSE 3000

# A number, so that Kubernetes `runAsNonRoot` can check it without an
# /etc/passwd. Group 0 is what OpenShift gives an arbitrary UID.
USER 10001:0

# `axum-1 ready` asks /readyz on the probe port, and reads the address from
# the variables above. /readyz fails after SIGTERM, so a container that drains
# shows as unhealthy and a proxy that reads the health status stops routing to
# it.
# The command gives up after three seconds at most, so the timeout here never
# cuts it off before it can say why it failed.
HEALTHCHECK --interval=10s --timeout=5s --start-period=5s --start-interval=1s --retries=3 \
    CMD ["/usr/local/bin/axum-1", "ready"]

# The server handles SIGTERM itself and starts no child process, so it runs as
# PID 1 with no init. Its shutdown takes up to 26 seconds with the default
# limits: stop it with a grace period above that (`docker stop --time 30`).
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/axum-1"]
CMD ["serve"]
