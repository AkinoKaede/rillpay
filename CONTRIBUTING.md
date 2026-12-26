# Contributing to RillPay

Thank you for contributing to RillPay. This guide covers local setup, code quality checks, testing, pull request expectations, and the release workflow.

## Prerequisites

Use a fresh checkout per operating system so compiled artifacts and local PostgreSQL clusters stay on the host that created them.

### Dev Container (Fastest)

Open the repository in the included [Dev Container](.devcontainer/devcontainer.json). It pre-installs PostgreSQL, Redis, all pinned `mise` toolchains, workspace dependencies, Foundry libraries, and Playwright's headless Chromium.

### Native Setup (Linux / macOS)

1. **System packages** — On Ubuntu 24.04 / Debian:

   ```sh
   sudo apt-get update
   sudo apt-get install -y build-essential cmake pkg-config curl postgresql redis-server
   ```

   On macOS (Homebrew):

   ```sh
   brew install postgresql@17 valkey cmake pkg-config
   ```

   Ensure `initdb`, `pg_ctl`, and `psql` are accessible together (if installed outside `PATH`, add `pg_config`'s directory to `PATH`), along with either `redis-server`/`redis-cli` or `valkey-server`/`valkey-cli`.

2. **Pinned toolchains via [mise](https://mise.jdx.dev/)** — [`mise.toml`](mise.toml) pins exact versions of `rust`, `node`, `pnpm`, `foundry`, `cargo-nextest`, `cargo-deny`, `shellcheck`, `shfmt`, and `jq`:

   ```sh
   mise trust
   mise install
   ```

3. **Workspace & Solidity dependencies**:

   ```sh
   pnpm install --frozen-lockfile
   (cd contracts && forge soldeer install)
   pnpm --dir web exec playwright install --with-deps chromium --only-shell
   ```

## Common Commands

Run all commands from the repository root unless noted otherwise:

| Command | Purpose |
| --- | --- |
| `pnpm dev` | Launch the full local devnet stack (PostgreSQL, Redis/Valkey, 23 Anvil chains, Rust gateway, Vite dev server) |
| `pnpm start` | Launch the local devnet stack using the release binary (`pnpm build` first) |
| `pnpm build` | Build Foundry contracts, production frontend bundle, and release `rillpay` binary with embedded UI |
| `pnpm lint` | Run `oxlint`, `oxfmt --check`, `forge fmt --check`, `forge lint`, `cargo fmt --check`, and `cargo clippy` |
| `pnpm check` | Run all linters plus `forge test`, TypeScript typecheck (`tsc -b`), `cargo nextest`, and `cargo deny check` |
| `pnpm test:local` | Boot an isolated temp devnet cluster and run contract tests, PostgreSQL storage tests, and Playwright E2E tests |
| `pnpm api-types` | Regenerate `web/src/lib/application-api.d.ts` from `rillpay openapi` and format it with `oxfmt` |

Check shell scripts directly before committing changes under `scripts/`:

```sh
shellcheck scripts/local scripts/package scripts/test-docker
shfmt -i 2 -d scripts/local scripts/package scripts/test-docker
```

## Component-Specific Guidelines

### Rust Backend (`src/`)

- `#![forbid(unsafe_code)]` and strict Clippy lints (`unwrap_used`, `dbg_macro`, `todo`, etc.) are enabled in [`Cargo.toml`](Cargo.toml).
- Run unit tests quickly with `cargo nextest run --locked`.
- Database schema changes go in [`src/storage/migration/`](src/storage/migration/) as forward-compatible SeaORM migrations. Never edit already-released migrations.
- When changing HTTP routes or payloads in `src/http/`, run `pnpm api-types` and verify `git diff --exit-code -- web/src/lib/application-api.d.ts`.

### Smart Contracts (`contracts/`)

`contracts/` follows the standard Foundry project layout (`src/`, `test/`, `script/`, `foundry.toml`, `soldeer.lock`):

```sh
cd contracts
forge test                   # Unit, fuzz, and stateful invariant tests
forge fmt --check            # Solidity formatting check
forge lint --severity high --deny warnings
forge inspect src/RillPay.sol:WalletRegistry storageLayout
```

- **UUPS upgrade safety:** `WalletRegistry` uses ERC-7201 namespaced storage (`rillpay.storage.WalletRegistry`). Preserve existing storage slot layouts and upgrade authorization checks (`proxiableUUID()`, `upgradeKind()`, `rillPayComponent()`) so live proxies can upgrade safely without corrupting state.
- **Production archive immutability:** Do not modify historical release artifacts under `contracts/releases/`.

### Web Frontend (`web/`)

- Linted with `oxlint` (including type-aware `oxlint-tsgolint`) and formatted with `oxfmt`.
- Type-checked via `pnpm --dir web check` (`tsc -b`).
- End-to-end browser tests live in `web/tests/` and run against the real local stack via `pnpm test:local`.

## Pull Request Checklist

Before opening a pull request:

1. **Describe the change clearly** — explain the motivation, observable behavior changes, reproduction steps, and which checks you ran.
2. **Add regression tests** — include unit, Foundry, storage, or Playwright tests for bug fixes and new features. Use local Anvil chains and test funds for any payment examples.
3. **Keep generated files & lockfiles in sync** — commit updated `Cargo.lock`, `pnpm-lock.yaml`, `contracts/soldeer.lock`, or `web/src/lib/application-api.d.ts` when dependencies or APIs change.
4. **Never commit secrets or local state** — keep `.env`, `*.key`, `*.rillpay`, `.local/`, and deployment broadcast artifacts out of git history and issue descriptions.
5. **Pass all checks**:

   ```sh
   shellcheck scripts/local scripts/package scripts/test-docker
   shfmt -i 2 -d scripts/local scripts/package scripts/test-docker
   pnpm check
   pnpm api-types && git diff --exit-code -- web/src/lib/application-api.d.ts
   pnpm test:local
   ```

## Building & Publishing Releases

### Local Verification

- **Native release archive:** Run `bash scripts/package` (requires `jq` and `shasum`). It builds the release binary, packs `dist/rillpay-<version>-<target>.tar.gz` and its `.sha256` file, unpacks the archive, and verifies `--version`, `contracts --help`, `openapi`, and static linking for musl targets.
- **Container smoke test:** Run `docker build -t rillpay:local .` followed by `bash scripts/test-docker`. This boots a disposable Compose stack with local manifests, checks `/health` and embedded frontend assets, recreates the container, and verifies key persistence across restarts.

### Automated GitHub Release Flow

1. Bump `version` in `Cargo.toml` and update `Cargo.lock`, then commit to `main` and confirm the **CI** workflow passes.
2. Dispatch **Actions → build → Run workflow** (`build.yml`) on that commit with `version` matching `Cargo.toml` (without `v`) and `prereleased` set appropriately. The workflow builds four Linux targets (`x86_64` and `aarch64`, both `gnu` and `musl`), verifies checksums, and creates a draft GitHub Release with `SHA256SUMS`.
3. Inspect the draft assets and release notes, then publish the release.
4. Publishing automatically triggers the **docker** workflow (`docker.yml`), which builds and smoke-tests `linux/amd64` and `linux/arm64` on native runners and publishes the multi-architecture manifest to `ghcr.io/akinokaede/rillpay` (`:<version>`, `:prereleased`, and `:latest` for stable releases).
