# Contributing to RillPay

Follow the [quick start](README.md#quick-start) to open the development container or install the native tools. Use a fresh checkout for each operating system so compiled dependencies and PostgreSQL data stay on the system that created them.

On Ubuntu 24.04, install the system dependencies with these commands.

```sh
sudo apt-get update
sudo apt-get install -y build-essential cmake pkg-config curl postgresql redis-server shellcheck
```

With rustup, Node.js 24 and pnpm installed, run these checks from the repository root as a regular user.

```sh
pnpm install --frozen-lockfile
pnpm --dir web exec playwright install --with-deps chromium --only-shell
shellcheck scripts/local scripts/package scripts/test-docker
pnpm check
pnpm test:local
pnpm build
```

For a native setup, make sure `initdb`, `pg_ctl` and `psql` are available together. If your distribution installs them outside `PATH`, put the matching `pg_config` on `PATH`. Install either `redis-server` and `redis-cli` or `valkey-server` and `valkey-cli`.

## Pull requests

Describe the behavior change, how to reproduce it and which checks you ran. Add regression coverage when fixing a bug. Use the local Anvil networks and test funds for payment examples.

- For API changes, run `pnpm api-types` and include the updated declarations. The command uses `rillpay openapi` and works before any service starts.
- For contract changes, compare `contracts/out/release.json` with the pinned release in `contracts/releases/`. Explain bytecode and storage layout changes before updating a release.
- For dependency changes, include the corresponding lockfile. Keep local state, credentials, private keys and deployment journals out of commits and issue reports.

## Build and publish releases

Run `bash scripts/package` with `jq` and `shasum` installed to build, unpack and check a native archive in `dist/`. To exercise the container locally, run `docker build -t rillpay:local .` and `bash scripts/test-docker`. The test starts a disposable Compose project with local chain manifests, checks the embedded web app and recreates the gateway with the same state volume.

1. Update the package version in `Cargo.toml` and `Cargo.lock`. Check that CI passes for the release commit.
2. Run **Actions → build → Run workflow** on that commit. Enter the Cargo version without `v` and select the prerelease option if appropriate. The workflow builds four Linux packages for x86-64 and ARM64 with glibc and musl, checks each archive and creates a draft with `SHA256SUMS`.
3. Review the assets and release notes, then publish the draft. **docker** tests both Linux architectures on native runners and publishes the tested images to `ghcr.io/akinokaede/rillpay`. Every release updates the version tag and `prereleased`. Stable releases and promotions also update `latest`.
