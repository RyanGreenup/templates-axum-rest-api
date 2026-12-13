set ignore-comments := true

# list the recipes
default:
  @just --list --unsorted

# fmt, supply chain, lint, docs (cheapest first)
check:
  cargo fmt --all --check
  cargo deny check
  cargo clippy --workspace --all-targets --all-features -- -D warnings
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps

# unit and integration tests through nextest, then doctests (nextest does not run those)
test *args:
  cargo nextest run --workspace --all-features {{ args }}
  cargo test --workspace --all-features --doc

# `check`, then `test`
check-test:
  just check
  just test

# `check-test`, scoped by cargo-delta to packages changed since `base` (incl. uncommitted)
check-delta base="main":
  #!/usr/bin/env bash
  set -euo pipefail
  impact() { cargo delta -c delta.toml impact --base-ref '{{ base }}' -f cargo-args "$@"; }
  # Modified packages need fmt; their dependents (affected) can break, so lint,
  # document and test those too.
  modified=$(impact --modified)
  affected=$(impact --affected 2>/dev/null)
  # cargo-deny checks the whole graph, not a package, so key it off its inputs.
  merge_base=$(git merge-base '{{ base }}' HEAD)
  if { git diff --name-only "$merge_base"; git ls-files --others --exclude-standard; } \
      | grep -qE '(^|/)(Cargo\.(toml|lock)|deny\.toml|justfile)$'; then
    supply_chain=changed
  fi
  if [ -z "$affected" ] && [ -z "${supply_chain:-}" ]; then
    echo "nothing to check since {{ base }}"
    exit 0
  fi
  echo "modified: ${modified:-none}"
  echo "affected: ${affected:-none}"
  [ -n "$modified" ] && cargo fmt --check $modified
  [ -n "${supply_chain:-}" ] && cargo deny check
  [ -z "$affected" ] && exit 0
  cargo clippy --all-targets --all-features $affected -- -D warnings
  RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps $affected
  cargo nextest run --all-features $affected

# apply rustc and clippy suggestions, then reformat
fix:
  # rustc's own suggestions (unused imports, edition idioms, etc.)
  cargo fix --workspace --all-targets --all-features --allow-dirty --allow-staged
  # clippy's suggestions, the aggressive pass
  cargo clippy --fix --workspace --all-targets --all-features --allow-dirty --allow-staged
  cargo fmt --all

# build the container image of the API
docker-build tag="axum-skeleton:local":
  docker build -f Dockerfile --target runtime -t '{{ tag }}' .

# hadolint on every Dockerfile, then trivy on the build config and the lockfile (needs mise)
docker-lint:
  #!/usr/bin/env bash
  set -euo pipefail
  find . -type f \( -name Dockerfile -o -name '*.Dockerfile' \) -not -path './target/*' -not -path '*/node_modules/*' -print0 \
    | xargs -0 mise exec -- hadolint
  mise exec -- trivy config .
  mise exec -- trivy fs --scanners vuln .

# build the image as ci/api:scan, then trivy and dockle on it (needs mise)
docker-scan: (docker-build "ci/api:scan")
  #!/usr/bin/env bash
  set -uo pipefail
  # Run both scanners, also when the first one fails, so that one run reports
  # every problem.
  # trivy finds no package in this image: it holds one stripped binary. The
  # dependencies are scanned from Cargo.lock, by `cargo deny` and `docker-lint`.
  failed=0
  mise exec -- trivy image ci/api:scan || failed=1
  mise exec -- dockle --exit-code 1 --exit-level warn ci/api:scan || failed=1
  exit "$failed"

# apply deploy/k8s to a k3s cluster in a container and assert that the API answers (needs mise and docker)
k8s-test:
  cd tests/k8s && mise exec -- bun install --frozen-lockfile
  cd tests/k8s && mise exec -- bun run typecheck
  cd tests/k8s && mise exec -- bun test

# format, validate and plan deploy/tofu against a mocked AWS provider: no credentials, nothing is made (needs mise)
tofu-check:
  #!/usr/bin/env bash
  set -euo pipefail
  cd deploy/tofu
  mise exec -- tofu fmt -check -recursive -diff
  # The root, then each module on its own: a module has tests of its inputs.
  for dir in . modules/*/; do
    echo "== ${dir}"
    mise exec -- tofu -chdir="${dir}" init -backend=false -input=false -lockfile=readonly >/dev/null
    mise exec -- tofu -chdir="${dir}" validate
    mise exec -- tofu -chdir="${dir}" test
  done

# typecheck deploy/cdk and assert on the template it synthesizes: no credentials, nothing is made (needs mise)
cdk-check:
  cd deploy/cdk && mise exec -- bun install --frozen-lockfile
  cd deploy/cdk && mise exec -- bun run typecheck
  cd deploy/cdk && mise exec -- bun test
