# syntax=docker/dockerfile:1.29@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183

# Build the `axum-skeleton` API image from the repository root:
#
#   docker build -f Dockerfile --target runtime -t axum-skeleton:local .
#
# Stages:
#   toolchain   pinned compiler and cargo-chef
#   api-plan    build recipe from workspace manifests and lockfile
#   api-deps    compiled dependencies, cached across source edits
#   api-build   statically linked workspace binary
#   runtime     binary on `scratch`
#
# You can build the image without secrets or build arguments in the binary.
# At run time, the server reads the `AXUM_SKELETON_*` variables listed in README.md.

# Pin cargo-chef to a release from https://crates.io/crates/cargo-chef.
ARG CARGO_CHEF_VERSION=0.1.78

# --- toolchain ---------------------------------------------------------------
# Keep the Rust version aligned with `channel` in rust-toolchain.toml.
# The build checks that they match.
#
# Alpine's `*-linux-musl` host target links statically by default. The binary
# runs on `scratch` without libc or a loader.
# If a dependency compiles C, add `apk add --no-cache musl-dev` and its required
# library here. Pin the package versions.
#
# Under many threads, the musl allocator is slower than glibc's. If profiling
# identifies a bottleneck, use another allocator in the binary (for example
# mimalloc), not a glibc runtime image.
FROM rust:1.97.1-alpine@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900 AS toolchain

ARG CARGO_CHEF_VERSION

# Keep image-only profile settings here rather than in Cargo.toml. Use the same
# values in `api-deps` and `api-build` to avoid recompiling dependencies.
#
# `RUSTUP_TOOLCHAIN` prevents rust-toolchain.toml from triggering a download.
# `strip=symbols` removes the symbol table but retains panic messages and locations.
ENV RUSTUP_TOOLCHAIN=1.97.1 \
  CARGO_PROFILE_RELEASE_STRIP=symbols \
  CARGO_INCREMENTAL=0 \
  CARGO_TERM_COLOR=never

WORKDIR /repo

# Fail a pipeline if any command fails. Later stages inherit this shell.
SHELL ["/bin/ash", "-eo", "pipefail", "-c"]

# Mount rust-toolchain.toml without copying it, so rustup cannot install a toolchain.
RUN --mount=type=bind,source=rust-toolchain.toml,target=/tmp/rust-toolchain.toml \
  pinned="$(sed -n 's/^channel = "\(.*\)"$/\1/p' /tmp/rust-toolchain.toml)" \
  && image="$(rustc --version | cut -d ' ' -f 2)" \
  && if [ "${pinned}" != "${image}" ]; then \
  echo "rust-toolchain.toml pins ${pinned:-nothing} and the base image has ${image}: update the FROM line and RUSTUP_TOOLCHAIN" >&2; \
  exit 1; \
  fi

# The per-project registry cache stores downloaded crates. Its id avoids lock
# contention with other projects on the same builder.
RUN --mount=type=cache,id=axum-skeleton-api-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
  cargo install --locked --version "${CARGO_CHEF_VERSION}" cargo-chef

# --- api-plan ----------------------------------------------------------------
# Reduce the workspace to recipe.json, without source files.
FROM toolchain AS api-plan

COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo chef prepare --recipe-path recipe.json

# --- api-deps ----------------------------------------------------------------
# Compile dependencies from the recipe. `--locked` rejects a stale Cargo.lock.
FROM toolchain AS api-deps

COPY --from=api-plan /repo/recipe.json recipe.json
RUN --mount=type=cache,id=axum-skeleton-api-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
  cargo chef cook --release --locked --package cli --bin axum-skeleton

# --- api-build ---------------------------------------------------------------
FROM api-deps AS api-build

COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN --mount=type=cache,id=axum-skeleton-api-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
  cargo build --release --locked --package cli --bin axum-skeleton

# `scratch` has no loader. Reject binaries that require one before `docker run`.
RUN readelf --program-headers --wide target/release/axum-skeleton > /tmp/program-headers \
  && if grep -q 'Requesting program interpreter' /tmp/program-headers; then \
  echo "axum-skeleton is linked dynamically and cannot run on scratch" >&2; \
  exit 1; \
  fi \
  && target/release/axum-skeleton --version

# --- runtime -----------------------------------------------------------------
# `scratch` holds only the binary, with no shell, package manager, or libc.
# The server does not make outbound TLS connections or read a time zone, so it can run without a CA bundle or tzdata.
# It doesn't write files and supports read-only root.
FROM scratch AS runtime

LABEL org.opencontainers.image.title="axum-skeleton" \
  org.opencontainers.image.description="An HTTP service that keeps a registry of users in memory" \
  org.opencontainers.image.source="https://github.com/ryangreenup/templates-axum-rest-api"

# The runtime user can execute the root-owned binary but cannot replace it.
COPY --from=api-build --chmod=0555 /repo/target/release/axum-skeleton /usr/local/bin/axum-skeleton

# Listen on every container interface. The default, 127.0.0.1, is unreachable
# through a published port. Publish port 3000 only. Keep probes and metrics on
# port 3001 away from clients.
ENV AXUM_SKELETON_HOST=0.0.0.0 \
  AXUM_SKELETON_PORT=3000 \
  AXUM_SKELETON_PROBE_PORT=3001

EXPOSE 3000

# A numeric user lets Kubernetes `runAsNonRoot` check it without /etc/passwd.
# OpenShift assigns arbitrary UIDs to group 0.
USER 10001:0

# `axum-skeleton ready` checks /readyz on the configured probe address.
# After SIGTERM, /readyz fails so health-aware proxies can stop routing traffic.
# The command times out after three seconds, before the healthcheck timeout.
HEALTHCHECK --interval=10s --timeout=5s --start-period=5s --start-interval=1s --retries=3 \
  CMD ["/usr/local/bin/axum-skeleton", "ready"]

# You can run the server without an init process. It handles SIGTERM and starts
# no child processes.
# With default limits, shutdown takes up to 26 seconds. Use a longer grace period
# (`docker stop --time 30`).
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/axum-skeleton"]
CMD ["serve"]
