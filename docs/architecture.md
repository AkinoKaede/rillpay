# Architecture

RillPay ships as a single Rust binary (`rillpay`) with an embedded React web application (`--features embed-web`). **PostgreSQL** stores all durable state (orders, ledger transfers, contract plans, RPC credentials, and jobs). **Valkey / Redis** carries ephemeral coordination state (job wake-up notifications, login sessions, rate limits, widget sessions, and cache locks).

```mermaid
flowchart LR
  Chains[EVM Networks] --> Scanner
  Scanner --> DB[(PostgreSQL)]
  Checkout[Checkout & Widgets] --> API[HTTP API]
  Dashboard --> API
  App[Merchant Apps] --> API
  API --> DB
  API <--> Redis[(Valkey / Redis)]
  DB --> Dispatcher
  Dispatcher --> Jobs[Webhook · Sweep · Pricing Workers]
  Jobs --> App
  Jobs --> Chains
```

---

## Code Map

| Path | Responsibility |
| --- | --- |
| [`src/http`](../src/http) | Dashboard, checkout, embed, and RFC 9421 Application APIs; OpenAPI spec & Scalar UI (`/docs/v1`) |
| [`src/identity`](../src/identity) | OPAQUE password auth, sessions, WebAuthn passkeys, TOTP MFA, Casbin RBAC |
| [`src/payments`](../src/payments) | Payment orders, deposit accounts, quote locking, receiving address allocation, history |
| [`src/ledger`](../src/ledger) | Precision arithmetic, credit accounting, order minimums, tolerance & review workflows |
| [`src/blockchain`](../src/blockchain) | Multi-chain block scanning, confirmation policies, RPC quorum pool & discovery |
| [`src/sweeps`](../src/sweeps) | Gas-aware batch sweeping, fee cap enforcement, fee-wallet monitoring |
| [`src/events`](../src/events), [`src/jobs`](../src/jobs), [`src/webhooks`](../src/webhooks) | Outbox events, PostgreSQL-leased durable jobs, Standard Webhooks delivery |
| [`src/storage`](../src/storage) | SeaORM entities and [versioned PostgreSQL migrations](../src/storage/migration) |
| [`src/contracts`](../src/contracts) | Self-verifying `CREATE2` handoff validation, on-chain UUPS checks, PostgreSQL import, RPC reserves |
| [`contracts`](../contracts) | Foundry project: [`src/RillPay.sol`](../contracts/src/RillPay.sol), deployment/governance scripts, unit/fuzz/invariant tests |
| [`web/src`](../web/src) | React 19 dashboard, hosted checkout page, and embeddable payment/deposit widgets |

---

## Multi-Application Tenancy

A RillPay instance operates one shared on-chain treasury while hosting multiple isolated **applications**.

- Each application maintains its own API secret, webhook endpoint and secret, IP allowlist, deposit currency/precision defaults, payment orders, deposit accounts, and reporting.
- Signed requests identify the application using `keyid="<application_id>"` in the RFC 9421 `Signature-Input` header.
- Creating an application writes only to PostgreSQL — no on-chain transaction is required. The initial application ID is `default`; additional applications receive IDs prefixed with `app_`.
- Disabling an application immediately rejects new signed API calls, order creation, and address issuance, while allowing scanning, settlement, webhooks, and sweeps to complete for funds already in flight.

---

## Orders and Deposit Accounts

### Payment Orders (`pay_…`)

A **payment** targets a specific fiat or token amount and remains open until settled or explicitly cancelled:

- Cancellation and settlement acquire the same PostgreSQL order lock. Once cancellation commits, any transfer processed afterward — even if mined earlier — is routed to **Review**.
- Confirmed transfers are grouped by `(receiving_address, chain, token_contract)`. Once a group reaches its configured token minimum, its entire accumulated balance counts toward the order; additional small top-ups on that same group continue counting until the balance is swept to zero.
- The order transitions to **paid** when qualifying confirmed value reaches `amount - tolerance`.
- By default, payers can combine multiple assets and chains across any of the order's assigned addresses.
- Hosted checkout, the payment iframe, and the signed address API share one quote calculation under the order lock. Displayed remaining amounts subtract only matching pending transfers `(address, chain, contract)` while waiting for on-chain confirmation before applying tolerance.

### Deposit Accounts (`dep_…`)

A **deposit account** has no fixed amount due and remains open until explicitly closed:

- Confirmed transfers accumulate per `(receiving_address, chain, token_contract)` quote group (the same unit used for sweep balances), and each group must meet its token minimum before crediting.
- Each account snapshots the application's currency, decimal precision (`0–48`), and auto-conversion setting at creation.
- Qualifying groups share an account-level remainder; credits round down to the configured precision under the order lock, leaving sub-unit remainders to roll into the next credit. Each credit carries a unique `credit_id` referenced by its credited transfers.
- Deposit accounts do not expose persistent public checkout URLs. Merchant backends interact via signed API requests or mint **15-minute scoped widget sessions** stored in Redis (holding the account ID and initial credited total). The embedded iframe can switch eligible assets, issue new addresses, submit transaction hashes, and inspect totals and the 10 most recent transfers (including pending). Address ownership and settlement remain completely independent of browser session lifetime.

### Receiving Addresses

- Every order or deposit account starts with **1 receiving address**, valid on every supported EVM chain.
- Payment orders allow up to **3 addresses**; deposit accounts allow up to **10 addresses**.
- The first extra address can be issued immediately; subsequent additions enforce a **10-minute cooldown**, with a rolling 24-hour cap of **3 extra addresses** per deposit account.
- PostgreSQL records timestamps and serializes issuance under the order lock; Redis enforces cross-order rate limits by application and client network.
- Addresses are derived deterministically via `CREATE2`, so no receiver contract is deployed on-chain until its first sweep.

### Quotes and Exchange Rates

- A payment quote locks an asset's exchange rate for **2 hours**, plus a **1-hour grace window** for the transaction to be included in a block.
- Refreshing an expired quote preserves the existing receiving address and ends the previous grace window.
- At confirmation, the ledger matches the block timestamp against active/grace quotes; transfers arriving after grace use the current rate at confirmation. Fixed rates never expire.
- Order totals sum token amounts grouped by identical recorded rate before dividing to **48 decimal places**. Lowering an asset minimum releases newly qualifying balances under the order lock within the same database transaction.
- When confirming a transfer, fixed pair rates take precedence over market rates; if no fresh rate is available within cache TTL (after attempting a refresh), the transfer enters **Review** with reason `unpriced`.

---

## Transfer-to-Credit Pipeline

1. **Detection (`scanner`)** — Detects an incoming transfer to a known receiver address and records it as **pending**.
2. **Confirmation (`scanner`)** — Waits until the block satisfies the network's confirmation policy (fixed block depth, `safe`, or `finalized`).
3. **Atomic Ledger Commit** — In a single PostgreSQL transaction, records the transfer (deduplicated by `(chain, tx_hash, log_index)`), updates order/deposit totals, and inserts an outbox event.
4. **Job Dispatch (`dispatcher`)** — Converts outbox events into leased PostgreSQL jobs and publishes a wake-up notice on Valkey/Redis.
5. **Delivery & Settlement (`webhooks`, `sweeps`, SSE)** — Dispatches signed webhooks, evaluates automatic sweep triggers, and pushes live updates to connected checkout and dashboard pages via Server-Sent Events.

### Manual Review Queue

Transfers for contracts absent from the asset catalog are ignored at detection so unsolicited spam tokens do not enter pending transfers, review queues, or webhooks. Recognized transfers that cannot be safely auto-credited (such as post-cancellation arrivals, unpriced transfers, or disabled catalog assets) move to **Review**. Dashboard badge alerts filter out assets disallowed at receipt (and any historical unknown-token observations), while **Payments → Review** displays the complete queue.

An Owner can inspect any item with **Review Payment**, supply a one-off exchange rate if missing, preview the resulting credit, and either:

- **Confirm** (requires a recognized asset permitted on the order; applies normal minimums and rounding; emits webhooks referencing the original transaction), or
- **Ignore** (moves the entry to **Ignored** in the dashboard while keeping its API status as `review`).

Both actions record the acting user and timestamp.

---

## Durable Job Queue

All background jobs live in **PostgreSQL**. Valkey/Redis acts strictly as a low-latency notification channel, so a cache outage may delay job pickup briefly without losing work.

- Workers acquire **60-second leases** on jobs; expired leases are automatically reclaimed by healthy workers.
- Job execution is **at-least-once**, which is why every outbound webhook includes a stable `webhook-id` for idempotent consumer deduplication.

---

## Automatic Sweep Engine

Operators can trigger manual sweeps at any time. When automatic sweeps are enabled, the `sweeps` worker evaluates each network every **30 seconds** and immediately upon balance, rate, or setting changes, pooling eligible balances across all applications and assets on that chain.

### Trigger Conditions

All four trigger rules and the valuation currency (default: **USD**) are configurable under **Treasury → Sweeps → Settings**, and individual rules can be toggled on or off (at least one rule must remain enabled while automatic sweeps are on). A sweep is triggered when any enabled condition is met:

1. Combined eligible value on the network reaches **Batch value** (default: **50**) and the oldest eligible balance has waited at least `RILLPAY_SWEEP_WAIT_SECS` (default: 5 minutes).
2. Eligible balances on the network reach **Balance count** (default: **16**, range `1–64`).
3. Any single balance reaches **Single balance** (default: **1,000**).
4. Any eligible balance has waited **Max wait** (default: **24 hours**, range `1–720`).
5. When **Batch value** is enabled, an unpriced balance has waited the default quiet period (`RILLPAY_SWEEP_WAIT_SECS`).

A balance's wait timer starts on its first transfer after being zero. Deposit account balances also observe a quiet window (default **5 minutes** quiet, capped at **15 minutes** of continuous deposits), bypassed by enabled **Single balance** or **Max wait** triggers.

### Batching, Gas Limits, and Fee Cap

- Each sweep transaction carries up to **64 balances**.
- Identical assets are grouped where possible and high-value balances are spread across batches.
- Any batch whose estimated gas (including a **20% live safety margin**) exceeds **5,000,000 gas** is split automatically.
- Estimated gas cost is checked against **Fee Cap (%)** (default: **1%** of batch USD value, enforced even on the 24-hour trigger). If exceeded, the worker uses average per-balance gas cost to select a smaller, higher-value subset and re-estimates, deferring dust balances.
- If the native coin or any asset in the batch lacks a current USD price, the percentage cap is skipped for that transaction (missing native rate alone still enforces batch thresholds on priced tokens). Gas estimation and sufficient native balance in the fee wallet are always required.
- If gas estimation reverts, the unsigned batch is recursively bisected to isolate the failing balance. Failing balances and disabled assets back off exponentially from **1 to 64 minutes** (manual retry is always available).

---

## Smart Contracts

All production contracts reside in [`contracts/src/RillPay.sol`](../contracts/src/RillPay.sol) (Solidity `0.8.39`, Cancun EVM, `via_ir = true`, MIT license):

| Contract | Role |
| --- | --- |
| `WalletRegistry` | Stores the chain's authorized treasury wallets (1–32), allowed assets, pause state, and 2-step ownership (`Ownable2StepUpgradeable`) |
| `RegistryProxy` | Immutable UUPS proxy for `WalletRegistry`, referenced by all receivers |
| `Receiver` | Shared minimal-proxy implementation; transfers balances exclusively to a destination chosen by `WalletRegistry` |
| `ReceiverDeployer` | Deploys `Receiver` clones via `CREATE2` and sweeps single-asset batches |
| `PaymentFactory` | UUPS-upgradeable orchestrator for mixed-asset batch sweeps |
| `RillProxy` | Immutable UUPS proxy for `PaymentFactory` |

### Deterministic Cross-Chain Addresses

1. Live deployments invoke Nick's deterministic `CREATE2` factory (`0x4e59b44847b379578588920ca78fbf26c0b4956c`) with salt `bytes32(0)`, identical creation init codes, and the same initial `owner` address on every target chain.
2. `RegistryProxy` is passed as a constructor argument to `ReceiverDeployer`, whose first `CREATE` (nonce `1`) deploys the shared `Receiver` implementation.
3. For each receiver slot, the gateway generates a random 32-byte salt stored in PostgreSQL and reused across every chain and asset:

   $$\text{address} = \text{last20}(\text{keccak256}(\texttt{0xff} \parallel \text{deployer} \parallel \text{salt} \parallel \text{keccak256}(\text{EIP1167InitCode}(\text{Receiver}))))$$

   Neither `chainId` nor token address enters the derivation, guaranteeing identical receiving addresses across all chains while keeping balances, wallets, approvals, and upgrades isolated per chain.

### Treasury Routing & Upgrade Governance

- **Permissionless Sweeps:** Anyone can invoke a sweep, but `Receiver` always queries `WalletRegistry` at transfer time so wallet updates apply immediately to both undeployed and already-deployed receivers.
- **Destination Selection:** `WalletRegistry` picks one destination per sweep via `keccak256(abi.encode(receiver, asset)) % wallets.length`. Distribution is uniform across random receivers and deterministic for a given `(receiver, asset)` pair until the wallet list changes.
- **Strict ERC-20 Accounting:** For ERC-20 sweeps, `Receiver` asserts that the destination wallet's balance increased by the exact transferred amount. **Fee-on-transfer and rebasing tokens are unsupported.**
- **UUPS Upgrades:** Both `WalletRegistry` and `PaymentFactory` share the registry owner as upgrade authority, disable implementation initializers, store registry state under ERC-7201 namespace `rillpay.storage.WalletRegistry`, and enforce `proxiableUUID()`, `upgradeKind()`, and `rillPayComponent()` checks. Proxy addresses and predicted receiver addresses remain unchanged across upgrades, and the Rust gateway verifies active implementations dynamically on-chain without static bytecode pinning.

---

## Security Model and Limits

Review every limitation below before operating on real networks:

- **Unaudited Contracts:** `contracts/src/RillPay.sol` has not received a formal third-party audit.
- **RPC Trust Model:** Critical reads on public RPC networks require consensus across at least **two distinct domain groups** (sourced from imported providers and verified rotating read reserves). Domain separation reduces but cannot eliminate shared upstream infrastructure risk. Configuring a single `RILLPAY_RPC_<chain>` override grants that endpoint full trust. Dashboard-added endpoints can vote only after passing deployment/height verification and can never confirm a payment without at least one imported endpoint or verified reserve agreeing. Sweep transactions are broadcast exclusively through imported HTTP endpoints.
- **Online Executor Key:** The sweep fee wallet uses an Ethereum V3 keystore (`0600`, separate password) or a cloud KMS/HSM signer. The gateway checks the signer address against the deployment. It cannot redirect customer funds, but its native gas balance is exposed if the host is compromised.
- **Stuck Sweep Transactions:** RillPay does not perform RBF gas-price bumping for already-broadcast sweep transactions; subsequent sweeps on that chain queue behind a stuck nonce.
- **Deep Reorganizations:** If an already-settled block is reorganized out, scanning halts immediately (`CHAIN_REORG`) for manual reconciliation — previously credited orders/deposits are not automatically reversed.
- **Internal Native Transfers:** Native coin transfers sent via internal contract calls (rather than top-level transactions) are not detected by the scanner.
- **Token Restrictions:** Fee-on-transfer, rebasing, and non-standard balance-mutating ERC-20 tokens are unsupported.
