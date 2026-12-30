# Security Policy

## Supported Versions

Security fixes are released on the latest `0.1.x` version on the `main` branch. Always upgrade to the latest release and verify published release checksums (`SHA256SUMS`) or container image digests (`ghcr.io/akinokaede/rillpay`) before deploying.

## Reporting a Vulnerability

**Do not open a public GitHub issue for security vulnerabilities.**

Please report suspected vulnerabilities privately using [GitHub Security Advisories](https://github.com/AkinoKaede/rillpay/security/advisories/new) on this repository. Include:

- Affected component (smart contracts, Rust gateway, HTTP API/auth, RPC verification, or web frontend)
- Version or commit SHA
- Clear reproduction steps or proof of concept
- Assessed impact and any suggested remediation

We aim to acknowledge reports within 72 hours and coordinate a fix and disclosure timeline with the reporter.

## Audit Status

> [!WARNING]
> The Solidity smart contracts in [`contracts/src/RillPay.sol`](contracts/src/RillPay.sol) and the Rust gateway have **not** undergone a formal third-party security audit. Evaluate the codebase and test thoroughly before accepting significant value on mainnet.

## Trust Boundaries & Key Separation

RillPay is designed around strict separation of privileges:

| Key / Credential | Where It Lives | Capabilities | Risk if Compromised |
| --- | --- | --- | --- |
| **Registry Owner (Safe Multisig)** | Offline / Hardware wallets | Set treasury wallets, allow/deny assets, pause sweeps, authorize UUPS upgrades, transfer ownership | Full routing control over all existing and future receivers on that chain |
| **Deployer Key** | Operator workstation only | Broadcasts deterministic `CREATE2` deployment transactions | Gas balance only; has no post-deploy administrative privileges |
| **Online Executor Key** | Sweep server (Ethereum V3 keystore with a separate password, or KMS/HSM) | Pays native gas to trigger sweeps (`ReceiverDeployer` / `PaymentFactory`) | Gas balance only; **cannot** redirect swept funds outside `WalletRegistry.wallets()` |
| **Application API & Webhook Secrets** | Merchant backend & PostgreSQL | Create orders/deposits and authenticate webhook deliveries | Scoped to a single application; cannot touch treasury wallets or other applications |
| **State Keys (`opaque`, `rpc.key`)** | Server `RILLPAY_STATE_DIR` (`0700`) | Server-side OPAQUE key material and AEAD encryption for stored RPC URLs/credentials | Compromise exposes operator-supplied RPC keys and invalidates password verifier trust |

## Operator Security Checklist

Before accepting live funds:

- **Use a Safe multisig** as `RILLPAY_OWNER` at the same address on every chain (never a hot wallet or the executor key).
- **Review EIP-7702 delegations** before enabling any destination wallet with delegated code.
- **Pin independent RPC providers** or review public RPC quorum settings; understand that a single `RILLPAY_RPC_<chain>` override grants full trust to that provider.
- **Terminate TLS at a reverse proxy** that strictly overwrites `X-Forwarded-For`, and keep `METRICS_ADDR` (if enabled) bound to loopback, a private management interface, or an internal Docker network.
- **Keep `/var/lib/rillpay` (`0700`) and `executor.json` (`0600`) private**. Back up PostgreSQL together with the state directory. Keep the executor password in a separate secret store, outside that backup.
- **Require MFA** (passkeys and/or TOTP authenticator) on all Owner and Operator dashboard accounts.
- **Review [Security Model and Limits](docs/architecture.md#security-model-and-limits)** for known protocol boundaries (deep reorganizations, fee-on-transfer/rebasing tokens, internal native transfers, and gas-price stuck sweeps).
