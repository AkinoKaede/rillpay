# RillPay

RillPay is a self-hosted **EVM payment gateway** written in **Rust**.

Assign **multiple receiving addresses** to a single order or deposit account. Each address stays the same across supported EVM chains.

A customer can pay part of an order on Ethereum and the rest on Base, even if they switch addresses. RillPay tracks both transfers against the same order.

## Quick Start

Run `pnpm dev` in the [Dev Container](.devcontainer/devcontainer.json) to try RillPay with test funds on local Anvil chains.

For a native setup on Linux or macOS, install rustup, Node.js 24, pnpm 12.30.1 and the [system dependencies](CONTRIBUTING.md). Run these commands from the repository root.

```sh
pnpm install --frozen-lockfile
pnpm dev
```

1. Open [localhost:5173](http://localhost:5173) and create the owner account.
2. Create an order and open its payment link.
3. Select **Simulate Payment** and check the order status in the dashboard.

Press Ctrl+C to stop. Local data stays in `.local/devnet`.

## Deployment

> [!WARNING]
> The standalone binary uses real networks by default. The contracts are unaudited. Review the [limits](docs/architecture.md#limits) before accepting funds.

1. Download a [release](https://github.com/AkinoKaede/rillpay/releases) and verify it against `SHA256SUMS`, or build with `pnpm build`.
2. [Deploy the contracts](docs/operations.md#go-live) from your workstation.
3. Run the gateway with [Docker Compose](docs/operations.md#docker-compose) or the [standalone binary](docs/operations.md#run-the-binary-yourself).

## Documentation

- [Receiving addresses](docs/architecture.md#addresses) — up to 3 per payment and 10 per deposit account.
- [API guide](resources/application-api.md) — payment links, widgets and webhooks. Open `/docs/v1` on your instance for the interactive reference.
- [Architecture](docs/architecture.md) — how RillPay tracks payments and moves funds to your wallets.
- [Operations](docs/operations.md) — configuration, backups and monitoring.
- [Contributing](CONTRIBUTING.md) — development setup, tests and releases.

## License

Copyright © 2026 Kaede Akino. [Apache-2.0](LICENSE) applies to RillPay, with [MIT](contracts/LICENSE-MIT) for [RillPay.sol](contracts/RillPay.sol). The [RPC catalog](resources/rpc-seeds.json) includes its own attribution.
