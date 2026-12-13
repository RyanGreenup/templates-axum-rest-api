# Agent Instructions

## Toolchains

- Use Cargo for Rust. The toolchain is pinned in `rust-toolchain.toml`.
- Use `mise exec -- bun` in `deploy/cdk` and `tests/k8s`. Keep each `bun.lock`
  with its `package.json`.

## Commands

| Task                                                    | Command                                                                   |
| ------------------------------------------------------- | ------------------------------------------------------------------------- |
| Test the OpenAPI generator’s spec contract              | `cargo test -p axum_openapi_spec_generator --test spec`                   |
| Test the CLI contract                                   | `cargo test -p cli --test cli`                                            |
| Test workspace rules                                    | `cargo test -p workspace_checks --test workspace`                         |
| Lint one crate (example: `http_server`)                 | `cargo clippy -p http_server --all-targets --all-features -- -D warnings` |
| Verify crates changed since `main` and their dependents | `just check-delta`                                                        |
| Run the full pre-merge gate                             | `just check-test`                                                         |
| Verify a deployment locally                             | `just k8s-test`, `just tofu-check`, or `just cdk-check`                   |

## Boundaries

- In `crates/axum_skeleton`, assemble feature routes in `app()`. Keep serving
  policy in `crates/http_server`.
- Use `utoipa` for the live API. Keep `crates/axum_openapi_spec_generator`
  independent of the application.
- Follow [Adding a crate](README.md#adding-a-crate) for new crates. Keep imports
  directed from `adapter` to `service` to `domain`, never upward.
- If the Rust toolchain pin changes, update the `FROM` line and
  `RUSTUP_TOOLCHAIN` in `Dockerfile`.
- Do not edit `variables.gen.tf` in either vendored OpenTofu module.

## References

| Need                                | Source                                                                           |
| ----------------------------------- | -------------------------------------------------------------------------------- |
| Setup and local tooling             | [Development](README.md#development)                                             |
| API contract                        | [API](README.md#api)                                                             |
| Server limits, probes, and shutdown | [Limits](README.md#limits), [Probes and shutdown](README.md#probes-and-shutdown) |
| Crate boundaries                    | [Layers](README.md#layers), [Serving](README.md#serving)                         |
| Experimental OpenAPI generator      | [Generator README](crates/axum_openapi_spec_generator/README.md)                 |
| Vendored OpenTofu modules           | [Module README](deploy/tofu/modules/README.md)                                   |

## Commit Attribution

- Add a `Co-Authored-By: Name <email>` trailer with the agent’s attribution
  byline to AI-authored commits.
