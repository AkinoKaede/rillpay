# Architecture

RillPay is one Rust binary with a React web app. PostgreSQL holds all lasting state. Redis carries job notices, sessions, rate limits and cache locks.

```mermaid
flowchart LR
  Chains[Networks] --> Scanner
  Scanner --> DB[(PostgreSQL)]
  Checkout --> API
  Dashboard --> API
  Application --> API
  API --> DB
  DB --> Dispatcher
  Dispatcher --> Jobs[Webhook, Sweep and Pricing Workers]
  Jobs --> Application
  Jobs --> Chains
```

## Code Map

| Path | Contents |
| --- | --- |
| [src/http](../src/http) | Dashboard, checkout and application APIs, OpenAPI |
| [src/identity](../src/identity) | Sign-in, sessions, passkeys, roles |
| [src/payments](../src/payments) | Orders, quotes, receiving addresses, history |
| [src/ledger](../src/ledger) | Totals, credits, payment and deposit minimums |
| [src/blockchain](../src/blockchain) | Scanning, confirmations, RPC pool |
| [src/sweeps](../src/sweeps) | Collecting funds, fee wallets |
| [src/events](../src/events), [src/jobs](../src/jobs), [src/webhooks](../src/webhooks) | Events, durable jobs, deliveries |
| [src/storage](../src/storage) | SeaORM entities and [versioned PostgreSQL migrations](../src/storage/migration) |
| [contracts](../contracts), [src/contracts](../src/contracts) | Solidity releases, standalone deployment CLI and verified database import |
| [web/src](../web/src) | Payment checkout, embedded deposit widget and dashboard |

## Applications

A deployment has one treasury. Each application has its own API credentials, webhooks, IP allowlist, deposit preferences, orders and reporting. Signed requests use the application ID as the signature key ID. Adding an application writes to PostgreSQL and requires no chain transaction. The first application has the ID `default`. An owner can turn an application off. It then rejects signed requests and issues no orders or addresses, while scanning, settlement, webhooks and sweeps continue for funds already sent.

## Orders and Deposit Accounts

A **payment** stays open until paid or explicitly closed. Cancellation and settlement share the order lock. Once cancellation commits, even transfers mined earlier go to review. Confirmed funds count toward payment by receiving address, chain and token contract. When a group reaches its token minimum, its accumulated value counts together. The group can then accept a small final payment until its balance is swept to zero. The order is paid when qualifying funds reach the amount less tolerance. By default, a customer can combine assets and networks. Hosted checkout and the payment iframe use the same checkout component. Both share the quote calculation with the signed address API. The gateway reads pending transfers and confirmed totals under a shared order lock. It subtracts only pending amounts matching the address, chain and contract from the displayed payment request. The ledger waits for confirmation before applying the tolerance.

A **deposit account** has no amount due and stays open until it is closed. Confirmed transfers accumulate by receiving address, chain and token contract. Each group corresponds to one quote, the unit used for sweep balances. Each group must meet its token minimum. Each account records the application’s currency, precision and conversion settings at creation. Qualified groups share an account-level remainder. Credits round down at the configured precision under the order lock, and transfers below one credit unit wait for the next positive credit. Each credited transfer stores its credit ID. Each credit has its own `credit_id`.

Only payments have persistent checkout tokens. Deposit accounts use signed application requests. The application can also issue a 15-minute widget session scoped to one open account. Redis holds the account ID and initial credited total. The iframe can select an eligible asset, switch or issue addresses, submit a transaction hash and read the account totals and up to 10 recent transfers, including pending transfers. It uses the same transfer history and confirmation policies as the application API. The embedding script asks the application backend for a fresh session before expiry. Address ownership and chain processing are independent of browser sessions.

### Addresses

Each order starts with one receiving address, which is the same on every network. Payments allow 3 addresses and deposit accounts 10. The first extra address is available immediately. Later additions require a 10-minute wait, with at most 3 extras per rolling day for deposits. PostgreSQL records creation times and serializes additions under the order lock. Redis limits address generation across orders by application and client network. Addresses are calculated with CREATE2, so no contract is deployed until funds are swept.

### Quotes

A payment quote fixes the exchange rate for one asset. Automatic rates are locked for 2 hours, plus 1 hour for the transfer to reach a block. Refreshing an expired quote keeps the address and ends the previous grace period. The ledger uses the block timestamp to look up the rate in effect, and uses the current rate at confirmation for transfers beyond the grace period. Fixed rates do not expire.

For order totals, RillPay adds the token amounts at each identical recorded rate before dividing to 48 decimal places. Minimums still apply independently to each address, network and contract. Lowering an asset minimum releases qualifying balances under the order lock in the same transaction.

RillPay records the rate for each transfer when it processes the network confirmation. A fixed rate for the pair takes priority. Otherwise RillPay uses the latest market rate within the configured cache lifetime and refreshes expired prices first. If no current rate is available, the deposit goes to review as `unpriced`. When several deposits reach the minimum together, each keeps its own value.

## From Transfer to Credit

1. The scanner finds a transfer to a known address and shows it as pending.
2. It waits for the confirmations set for that network.
3. One database transaction records the transfer, updates the totals and stores the event. A transfer is identified by chain, transaction and log index, so it counts only once.
4. The dispatcher turns the event into jobs.
5. Workers send webhooks and evaluate sweeps. Open pages refresh through server-sent events.

A transfer that cannot be matched safely goes to **review**. The dashboard alert excludes unknown tokens and assets disallowed at receipt. The full queue is available under **Payments → Review**.

The owner can select **Review Payment** to check the transfer and preview its effect on the order. A missing rate can be supplied for that transfer alone. Confirmation requires a recognized asset allowed for the order and applies the usual minimums and rounding. The resulting webhook references the original transaction. Transaction history shows one entry per transfer. **Ignore** moves the record to **Ignored** in the dashboard and leaves its API status as `review` because it remains uncredited. Both decisions record the actor and time.

## Jobs

Jobs are stored in PostgreSQL. Redis only announces them, so a Redis outage delays work but does not lose it. A worker leases a job for 60 seconds, and another worker takes over if the lease expires. Delivery is at least once, which is why webhooks carry a stable `webhook-id`.

## Sweeps

An operator can sweep an available balance at any time. With automatic sweeps on, RillPay checks every 30 seconds and when balances, rates or sweep settings change. Each network pools eligible balances across applications and assets. The worker attempts a sweep when any of these conditions holds.

- The network total reaches **Batch Threshold (USD)** and the oldest eligible balance has waited 5 minutes by default.
- At least 16 balances are ready on the network.
- A single balance is worth at least 1,000 USD.
- A balance has waited 24 hours.
- A balance has no current USD price and has waited the usual 5 minutes by default.

A balance starts waiting when its first transfer arrives after the balance was zero. A deposit account becomes eligible after 5 quiet minutes or 15 minutes of continuous receipts by default. Large balances and balances waiting 24 hours bypass this quiet period. Pending confirmations, reservations and retry delays still apply.

Each automatic sweep carries up to 64 balances. The worker splits batches whose gas limit exceeds 5,000,000, including the 20% margin on live networks. The worker groups identical assets where possible and spreads larger balances of each asset across its batches. It compares the estimated fee with **Fee Cap (%)**, which defaults to 1% of the transaction's total value. If the estimate is too high, the worker uses the average estimated cost per balance to select a smaller group of higher-value balances and estimates it again. Other balances stay pending. This check also applies to the 24-hour trigger.

If the network's native coin or any asset in a transaction lacks a current USD rate, the worker skips the percentage check for that transaction. A missing native coin rate alone still allows the worker to apply the batch threshold to priced tokens. All transactions require a gas estimate and enough native currency in the fee wallet.

If estimation reverts, the worker splits the unsigned batch and retries each half. Isolated failures and disabled assets use exponential backoff from 1 to 64 minutes. Operators can retry manually.

## Contracts

All contracts are in [RillPay.sol](../contracts/RillPay.sol).

| Contract | Role |
| --- | --- |
| `WalletRegistry` | Holds the chain’s shared treasury wallets and allowed assets, and can pause sweeps |
| `RegistryProxy` | Stable UUPS entry point for `WalletRegistry`, shared by all receivers |
| `Receiver` | The receiving address. It can only send funds to a wallet from the registry |
| `ReceiverDeployer` | Deploys receivers and sweeps them, alone or in batches of one asset |
| `PaymentFactory` | Sweeps mixed batches. The registry owner can upgrade it |
| `RillProxy` | Proxy in front of `PaymentFactory` |

Live deployments use the same CREATE2 factory at `0x4e59b44847b379578588920ca78fbf26c0b4956c`, zero deployment salt, pinned creation code and original registry owner on every network. The registry proxy address is a constructor argument to `ReceiverDeployer`. Its first CREATE (nonce 1) deploys the shared `Receiver` implementation.

The gateway stores a random 32-byte salt per receiver slot and reuses it across networks and assets. It builds the EIP-1167 clone initialization code with the shared implementation and takes the last 20 bytes of `keccak256(0xff || deployer || salt || keccak256(cloneInitCode))`. The chain ID and asset are absent from this calculation. Each network has its own balances, wallet configuration, approvals and upgrades.

Anyone can trigger a sweep. The receiver calls the registry at transfer time, so wallet changes also apply to existing receivers. The registry selects one wallet for the entire balance using `keccak256(abi.encode(receiver, asset)) % wallets.length`. Each wallet has an equal chance across randomly generated receivers. Repeated sweeps of the same pair use the same wallet until the list changes. Reordering, adding or removing wallets can redirect funds. Total amounts per wallet can differ.

The gateway checks registry availability before issuing an address. Scanning continues during pauses. For standard ERC-20 transfers the receiver verifies that the destination balance increased by the full amount. Fee-on-transfer and rebasing assets are unsupported.

The registry owner manages wallets, asset permissions, pauses and both UUPS upgrades. Each proxy initializes in its constructor. Both implementation contracts disable initialization. The registry stores its routing state under the ERC-7201 namespace `rillpay.storage.WalletRegistry`. Each upgrade checks that the new implementation has the correct component type. Both proxy addresses and all receiver predictions stay fixed across upgrades. The registry can change where existing receivers send funds, so its upgrade authority controls routing for all deposits. The current owner proposes an ownership transfer and the next owner accepts it.

## Limits

Know these before you accept real funds:

- **RPC trust** comes from operator-selected endpoints or the imported public providers and verified read reserves from the bundled catalog. Public critical reads need agreement from at least two domain groups. Domain diversity cannot guarantee independent infrastructure. With multiple endpoints a second node must confirm each payment. An explicit single endpoint is fully trusted. An owner can let a dashboard endpoint take part in these reads after it passes the deployment checks. It cannot confirm anything alone, because every agreement needs a vote from an imported endpoint or a verified reserve. Transactions are only broadcast through the imported endpoints. All other dashboard endpoints are only monitored.
- **Executor key:** the key that pays sweep gas is a file on the server. There is no KMS or hardware signer. It cannot redirect funds, because receivers only pay wallets in the registry, but its gas balance is at risk.
- **Stuck sweeps:** RillPay does not raise the fee of a sweep that is already sent. Later sweeps on that network wait behind it.
- **Deep reorganizations:** scanning stops on a mismatch, but credited transfers are not reversed.
- **Internal transfers:** native coins sent from inside a contract call are not detected.
- **Audit:** the contracts have not been audited.
