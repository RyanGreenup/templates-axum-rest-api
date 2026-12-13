# Axum Skeleton

Rust workspace. Conventions are in `docs/workspace-checklist.md`; read it before
adding crates, dependencies or lints.

- Routes, handlers and domain logic go in `crates/axum_skeleton`, which exposes a plain
  axum `Router`. How a router is served (limits, probes, shutdown) goes in
  `crates/http_server`. `crates/cli` only parses, calls and prints.
- `crates/axum_openapi_spec_generator` is a vendored work in progress that no
  other member uses yet. Its design is in its `docs/architecture.md` and the
  remaining work in its `docs/roadmap.md`; keep both current in the same change
  as its code.
- Add dependencies to `[workspace.dependencies]` in the root `Cargo.toml`, then
  `<name>.workspace = true` in the member.
- Prefer `#[expect(..., reason = "...")]` over `#[allow]` when a lint must be silenced.
- Verify with `just check-test`. Do not report work complete until it passes.
