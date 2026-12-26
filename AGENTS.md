# RillPay

RillPay is a self-hosted EVM payment gateway. See [architecture](docs/architecture.md)
for payment flows and [CONTRIBUTING.md](CONTRIBUTING.md) for setup and PR checks.
Run commands from the repository root using the tool versions in `mise.toml`.

## Local development

- Use `pnpm dev` to start PostgreSQL, Redis or Valkey, local Anvil chains, the
  Rust gateway and Vite. Use test funds. The standalone binary defaults to live networks.
- Keep secrets, local state and deployment broadcasts out of commits and issue reports.
- Run `pnpm build` to build the contracts, frontend and release binary with embedded UI.

## Changes by component

- **Rust** (`src/`, `tests/`) — Follow the lints in `Cargo.toml`. Add forward-compatible
  SeaORM migrations in `src/storage/migration/`. Never edit released migrations.
  Run `cargo nextest run --locked`.
- **HTTP API** — After changing routes or payloads in `src/http/`, run `pnpm api-types`.
  Review and include any changes to `web/src/lib/application-api.d.ts`.
- **React and TypeScript** (`web/src/`) — Use oxlint and oxfmt. Run
  `pnpm --dir web check` for type checking. Browser tests live in `web/tests/`.
- **Solidity** (`contracts/`) — Preserve WalletRegistry's ERC-7201 storage layout
  and UUPS upgrade authorization checks. Never edit archives in `contracts/releases/`.
  Run `forge test --root contracts`.

## Verification

Add regression coverage for fixes and features. Keep lockfiles in sync with dependencies.
Before opening a PR, follow [.github/workflows/ci.yml](.github/workflows/ci.yml).

```sh
shellcheck scripts/local scripts/package scripts/test-docker
shfmt -i 2 -d scripts/local scripts/package scripts/test-docker
pnpm check
pnpm api-types
git diff --exit-code -- web/src/lib/application-api.d.ts
pnpm test:local
```

`pnpm check` runs lint, contract tests, TypeScript checks, Rust tests and cargo-deny.
`pnpm test:local` starts an isolated devnet for contract, PostgreSQL and Playwright tests.
