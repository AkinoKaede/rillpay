# RillPay

[![CI](https://github.com/AkinoKaede/rillpay/actions/workflows/ci.yml/badge.svg)](https://github.com/AkinoKaede/rillpay/actions/workflows/ci.yml)
[![Docker](https://github.com/AkinoKaede/rillpay/actions/workflows/docker.yml/badge.svg)](https://github.com/AkinoKaede/rillpay/actions/workflows/docker.yml)
[![Release](https://img.shields.io/github/v/release/AkinoKaede/rillpay)](https://github.com/AkinoKaede/rillpay/releases)
[![License](https://img.shields.io/badge/license-Apache--2.0%20%2F%20MIT-blue.svg)](LICENSE)

**RillPay** is a self-hosted, multi-application **EVM cryptocurrency payment gateway** built in **Rust**, with a **React** dashboard and checkout UI and **Foundry**-managed **Solidity** smart contracts.

Assign multiple deterministic receiving addresses to a single payment order or deposit account. Every address stays identical across all 23 supported EVM chains — a customer can pay part of an order on Ethereum and finish it on Base, even across different assets or assigned addresses, while RillPay reconciles every transfer under one order.

> [!WARNING]
> **Read before accepting real funds:** The standalone binary targets **live networks by default**, and the smart contracts have **not undergone a formal third-party security audit**. Review the [security model and limits](docs/architecture.md#security-model-and-limits) and [SECURITY.md](SECURITY.md) before deploying to production.

---

## Key Features

- **Cross-Chain Deterministic Addresses** — Computes receiver addresses off-chain via EIP-1167 minimal proxies and `CREATE2` (`0x4e59b448...`). No contract is deployed until funds are swept; every order supports up to **3 addresses** and every deposit account up to **10 addresses**, identical across every enabled network.
- **Payments & Deposit Accounts** — Supports both fixed-amount **payment orders** (with partial/split-payment accumulation, quote rate locks, tolerance, and hosted/embedded checkout) and long-lived **deposit accounts** (per-address/asset minimums, configurable credit precision up to 48 decimals, and embeddable 15-minute widget sessions).
- **Non-Custodial Treasury Routing** — Funds swept from receivers can only be transferred to treasury destinations registered in the chain's `WalletRegistry` (up to 32 destinations with uniform per-receiver distribution). The online sweep executor only pays gas and can never redirect funds.
- **Gas-Aware Automatic Sweeps** — Batches up to **64 balances** per sweep transaction, splits batches exceeding 5,000,000 gas, enforces configurable USD batch thresholds and percentage fee caps, and isolates failing assets with exponential backoff.
- **Multi-Application API & Webhooks** — Host multiple isolated applications on one treasury, each with its own [RFC 9421](https://www.rfc-editor.org/rfc/rfc9421.html) HMAC-SHA256 API credentials, IP allowlists, deposit rules, and [Standard Webhooks](https://www.standardwebhooks.com/) deliveries. Interactive OpenAPI reference is served at `/docs/v1`.
- **Hardened Operations & Security** — Multi-provider RPC quorum with automatic public-endpoint discovery, OPAQUE password authentication + WebAuthn passkeys + TOTP MFA, Casbin RBAC (`Owner`, `Operator`, `Viewer`), PostgreSQL-durable job queues, dedicated Prometheus `METRICS_ADDR` endpoint (with an example Prometheus + Grafana Compose overlay), and Telegram fee-wallet alerts.
- **Upgradeable Foundry Contract Workflow** — Smart contracts are developed, tested, deployed, governed, and UUPS-upgraded natively with Foundry (`forge`, `cast`, `anvil`), with Safe Transaction Builder v1.0 batch export and zero static bytecode pinning in the Rust server.

---

## Architecture at a Glance

```mermaid
flowchart LR
  Chains[EVM Networks] --> Scanner[Chain Scanner]
  Scanner --> DB[(PostgreSQL)]
  Checkout[Hosted & Embedded Checkout] --> API[Axum HTTP API]
  Dashboard[Operator Dashboard] --> API
  App[Merchant Applications] --> API
  API --> DB
  API <--> Cache[(Valkey / Redis)]
  DB --> Dispatcher[Job Dispatcher]
  Dispatcher --> Workers[Webhook · Sweep · Pricing Workers]
  Workers --> App
  Workers --> Chains
```

| Layer | Stack |
| --- | --- |
| **Gateway & Workers** | Rust (Edition 2024), Axum, Tokio, SeaORM, Alloy |
| **Web UI & Widgets** | React 19, TypeScript, Vite, Tailwind CSS, TanStack Query |
| **Smart Contracts** | Solidity `0.8.39` (Cancun / `via_ir`), Foundry, OpenZeppelin UUPS |
| **Data & Coordination** | PostgreSQL 19 (durable ledger & jobs), Valkey 9 / Redis (sessions, rate limits, notices) |

---

## Supported Networks

RillPay ships with built-in network metadata, preset token catalogs, and public RPC seed directories for **23 EVM chains** (see [`resources/networks.json`](resources/networks.json) and [`resources/asset-seeds.json`](resources/asset-seeds.json)):

| Network | Chain ID | Native | Default Confirmation Policy |
| --- | ---: | --- | --- |
| Ethereum | `1` | `ETH` | 12 confirmations |
| Optimism | `10` | `ETH` | 1 confirmation |
| Cronos | `25` | `CRO` | `finalized` |
| BNB Smart Chain | `56` | `BNB` | `finalized` |
| Gnosis | `100` | `XDAI` | `finalized` |
| Unichain | `130` | `ETH` | 1 confirmation |
| Polygon | `137` | `POL` | `finalized` |
| Monad | `143` | `MON` | `finalized` |
| Sonic | `146` | `S` | `finalized` |
| X Layer | `196` | `OKB` | 1 confirmation |
| opBNB | `204` | `BNB` | `finalized` |
| World Chain | `480` | `ETH` | 1 confirmation |
| Sei Network | `1329` | `SEI` | `finalized` |
| Mantle | `5000` | `MNT` | 1 confirmation |
| Base | `8453` | `ETH` | 1 confirmation |
| Plasma | `9745` | `XPL` | `finalized` |
| Arbitrum One | `42161` | `ETH` | 1 confirmation |
| Celo | `42220` | `CELO` | 1 confirmation |
| Avalanche C-Chain | `43114` | `AVAX` | `finalized` |
| Ink | `57073` | `ETH` | 1 confirmation |
| Linea | `59144` | `ETH` | 1 confirmation |
| Berachain | `80094` | `BERA` | `finalized` |
| Scroll | `534352` | `ETH` | 1 confirmation |

---

## Quick Start (Local Development)

Try RillPay locally against 23 local Anvil chains with simulated test funds — no real keys or mainnet RPCs required.

### Option 1: Dev Container (Recommended)

Open the repository in a [Dev Container](.devcontainer/devcontainer.json) (VS Code, Cursor, JetBrains, or GitHub Codespaces). All toolchains, PostgreSQL, Redis, Foundry dependencies, and Playwright browsers are installed automatically. Then start the local stack:

```sh
pnpm dev
```

### Option 2: Native Setup (Linux / macOS)

1. Install system services: PostgreSQL (`initdb`, `pg_ctl`, `psql`) and Redis or Valkey (`redis-server`/`valkey-server`), plus a C toolchain (`build-essential`, `cmake`, `pkg-config` on Debian/Ubuntu). See [CONTRIBUTING.md](CONTRIBUTING.md#prerequisites) for platform details.
2. Install pinned developer toolchains with [mise](https://mise.jdx.dev/) (Rust, Node.js, pnpm, Foundry, `cargo-nextest`, `cargo-deny`, `shellcheck`, `shfmt`, `jq`), install dependencies, and start the devnet cluster:

```sh
mise trust && mise install
pnpm install --frozen-lockfile
(cd contracts && forge soldeer install)
pnpm dev
```

### First Test Payment

1. Open **[http://localhost:5173](http://localhost:5173)** and create the initial **Owner** account.
2. Create a payment order in the dashboard and open its checkout link.
3. Click **Simulate Payment** to broadcast a test transfer on the local Anvil chain and watch the order settle and sweep in real time.

Press `Ctrl+C` to stop all local services cleanly. Local state persists in `.local/devnet`.

---

## Production Deployment

Production deployments separate **workstation contract administration** (Foundry + hardware wallet / Safe multisig) from the **online gateway host** (Rust binary or Docker container + PostgreSQL + Valkey):

1. **Obtain the release** — Download a prebuilt archive from [GitHub Releases](https://github.com/AkinoKaede/rillpay/releases) and verify `SHA256SUMS`, pull the multi-arch container image from `ghcr.io/akinokaede/rillpay`, or build from source with `pnpm build`.
2. **Deploy & configure contracts** — Run `contracts/script/Deploy.s.sol` and `contracts/script/Govern.s.sol` from your workstation to deploy deterministically via `CREATE2`, set treasury destination wallets, authorize assets, and export `handoff.rillpay`.
3. **Verify & import on the server** — Run `rillpay contracts import handoff.rillpay --owner "$SAFE"` to verify all on-chain code, proxy links, receipts, and receiver predictions before committing the deployment to PostgreSQL.
4. **Run the gateway** — Start the service with [Docker Compose](docs/deployment.md#docker-compose) or the [standalone binary](docs/deployment.md#standalone-binary-and-worker-roles) behind a TLS-terminating reverse proxy.

Follow the step-by-step **[Production Deployment Guide](docs/deployment.md)** for full commands, Safe multisig workflows, UUPS upgrades, and cross-chain expansion.

---

## Documentation

| Document | Description |
| --- | --- |
| [Architecture](docs/architecture.md) | System components, payment & deposit lifecycle, sweep engine, smart contracts, and security limits |
| [Deployment & Contracts](docs/deployment.md) | Foundry `CREATE2` deployment, Safe governance, UUPS upgrades, cross-chain expansion, Docker Compose, and systemd/binary setup |
| [Operations](docs/operations.md) | Environment variables, Redis DB layout, RPC quorum & discovery, confirmations, exchange rates, webhooks, backups, and monitoring |
| [Application API Guide](resources/application-api.md) | RFC 9421 request signing, payment links, embeddable widgets, and webhooks (interactive OpenAPI UI at `/docs/v1`) |
| [Contributing](CONTRIBUTING.md) | Development setup, repository layout, linting/testing commands, PR guidelines, and release process |
| [Security Policy](SECURITY.md) | Vulnerability reporting, threat model, and operator security checklist |

---

## Repository Layout

```text
.
├── src/                        # Rust gateway binary (HTTP API, scanner, ledger, sweeps, webhooks, contracts CLI)
├── contracts/                  # Foundry project (src/RillPay.sol, script/, test/, foundry.toml)
├── web/                        # React 19 + TypeScript dashboard, checkout, and embeddable widgets
├── resources/                  # Network catalog, asset presets, RPC seed directory, OpenAPI guide
├── scripts/                    # Local devnet launcher, release packager, Docker smoke test
├── deploy/observability/       # Example Prometheus config, Grafana dashboard, and alert rules
├── docs/                       # Architecture, deployment, and operations documentation
├── compose.yaml                # Production Docker Compose stack (PostgreSQL 19, Valkey 9, RillPay)
├── compose.observability.yaml  # Optional Prometheus + Grafana overlay for METRICS_ADDR
└── Dockerfile                  # Multi-stage Debian Trixie container image
```

---

## License

Copyright © 2026 Kaede Akino.

- RillPay gateway, web UI, scripts, and documentation are licensed under the **[Apache License 2.0](LICENSE)** (see [`NOTICE`](NOTICE)).
- Smart contracts in [`contracts/src/RillPay.sol`](contracts/src/RillPay.sol) are licensed under the **[MIT License](contracts/LICENSE-MIT)**.
- Bundled public RPC seed data in [`resources/rpc-seeds.json`](resources/rpc-seeds.json) carries its own source attribution.
