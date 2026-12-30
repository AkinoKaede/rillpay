# Operations Guide

This guide covers day-to-day administration, configuration, RPC management, backups, monitoring, and local devnet operation. For initial contract deployment, Safe governance, UUPS upgrades, and installation, see [Production Deployment & Contract Lifecycle](deployment.md).

---

## Environment Variables

`rillpay contracts import` / `verify` / `status` also accept per-chain `RILLPAY_RPC_<chain_id>` overrides (see [RPC Selection & Quorum](#rpc-selection-and-quorum)).

| Variable | Default | Purpose |
| --- | --- | --- |
| `DATABASE_URL` | *Required* | PostgreSQL connection URL |
| `REDIS_URL` | *Required* | Valkey or Redis connection URL (optional logical DB path) |
| `REDIS_DB` | URL DB or per-feature defaults | Shared logical Redis database index |
| `REDIS_DB_QUEUE` | `0` | Job wake-up notifications |
| `REDIS_DB_AUTH` | `1` | Login sessions, challenges, invitations, and request nonces |
| `REDIS_DB_LIMITS` | `2` | Rate limit counters |
| `REDIS_DB_CACHE` | `3` | Exchange-rate refresh locks and cached chain heads |
| `RILLPAY_MODE` | `live` | `live` for real networks; `local` for local Anvil devnets |
| `RILLPAY_STATE_DIR` | *Required* (`.local/devnet` in local mode) | Private (`0700`) directory holding `opaque`, `rpc.key`, and optional `executor.json` |
| `RILLPAY_EXECUTOR_KEYSTORE_FILE` | `$RILLPAY_STATE_DIR/executor.json` | Ethereum V3 keystore (`0600`) for the sweep signer |
| `RILLPAY_EXECUTOR_KEYSTORE_PASSWORD_FILE` | Unset | Private password file (`0400` or `0600`). One trailing LF or CRLF is removed |
| `RILLPAY_EXECUTOR_KEYSTORE_PASSWORD` | Unset | Alternative to the password file for direct secret injection. Prefer the file and never put passwords in command arguments |
| `RILLPAY_EXECUTOR_KMS` | Off | Cloud KMS/HSM executor key (`aws:<id>`, `azure:<url>`, or `gcp:<resource>`); mutually exclusive with explicit keystore and password settings |
| `RILLPAY_ORIGIN` | *Required* (`http://localhost:5173` in local mode) | Public HTTPS origin (`scheme://host[:port]`, no path) for links, RFC 9421 signatures, WebAuthn passkeys, and Turnstile |
| `RILLPAY_HTTP_HOST` | `127.0.0.1` (`0.0.0.0` in Docker) | HTTP bind address |
| `RILLPAY_HTTP_PORT` | `5173` (`17890` without `embed-web`) | HTTP listening port |
| `METRICS_ADDR` | Off | Dedicated Prometheus metrics bind address (`127.0.0.1:9464`, `:9464`, etc.); serves `GET /metrics` on a separate listener across `all`, `serve`, and `worker` roles |
| `RILLPAY_SWEEP_WAIT_SECS` | `300` | Minimum wait time (seconds) before pooling balances into an automatic sweep |
| `RATE_API_URL` | `@fawazahmed0/currency-api` (jsDelivr) | Base URL for automatic exchange rates (appends `<lowercase_code>.json`) |
| `TURNSTILE_SITE_KEY`, `TURNSTILE_SECRET_KEY` | Off | Cloudflare Turnstile challenge on dashboard sign-in (set both) |
| `RILLPAY_TELEGRAM_BOT_TOKEN`, `RILLPAY_TELEGRAM_CHAT_ID` | Off | Telegram bot notifications for low fee-wallet balances |
| `RUST_LOG` | `rillpay=info` | Tracing filter (e.g., `rillpay=info,tower_http=warn`) |

### Executor keystore and migration

The gateway and `rillpay contracts` use the same signer configuration. Without a keystore, password settings or KMS, the gateway can settle payments but cannot send sweeps. A configured keystore requires exactly one nonempty password source. Only the offline `keystore` commands prompt for hidden input.

**Existing executors** — RillPay reads only encrypted Ethereum V3 keystores for local signing. If you need to keep the same address, use Foundry on a trusted offline machine to import the key interactively into a new private directory. Keep the password in a separate secret store.

```sh
umask 077
mkdir -m 700 ./keystores
cast wallet import executor.json --keystore-dir ./keystores --interactive
rillpay keystore address --path ./keystores/executor.json
```

Compare the returned address with the executor in the deployment. Install the encrypted file as `$RILLPAY_STATE_DIR/executor.json` with mode `0600` and provision its password separately. For Docker, see [deployment](deployment.md#docker-compose). Verify the signer with `rillpay contracts status --all` before resuming sweeps. Retire plaintext copies and review old backups. Encryption cannot undo previous exposure.

### Cloud KMS / HSM Executor Signers

You can sign sweeps with AWS KMS, Azure Key Vault / Managed HSM, or GCP Cloud KMS by building with the matching Cargo feature (`kms-aws`, `kms-azure`, `kms-gcp`, or `kms` for all three; for Docker pass `--build-arg CARGO_FEATURES=embed-web,kms`):

- **AWS (`--features kms-aws`)**: `RILLPAY_EXECUTOR_KMS="aws:<key-id-or-arn-or-alias>"` using an asymmetric `ECC_SECG_P256K1` (`SIGN_VERIFY`) key and standard AWS credentials (`kms:GetPublicKey` + `kms:Sign`).
- **Azure (`--features kms-azure`)**: `RILLPAY_EXECUTOR_KMS="azure:https://<vault>.vault.azure.net/keys/<name>[/<version>]"` (or `managedhsm.azure.net`) using an `EC` / `EC-HSM` `P-256K` key (`keys/get` + `keys/sign`). Authenticates via Workload Identity (`AZURE_FEDERATED_TOKEN_FILE`), Service Principal (`AZURE_TENANT_ID` + `AZURE_CLIENT_ID` + `AZURE_CLIENT_SECRET`), or Managed Identity (optionally scoped with `AZURE_CLIENT_ID`).
- **GCP (`--features kms-gcp`)**: `RILLPAY_EXECUTOR_KMS="gcp:projects/<project>/locations/<location>/keyRings/<ring>/cryptoKeys/<key>/cryptoKeyVersions/<version>"` using an `ASYMMETRIC_SIGN` / `EC_SIGN_SECP256K1_SHA256` key and Google Application Default Credentials (`cloudkms.cryptoKeyVersions.viewPublicKey` + `cloudkms.cryptoKeyVersions.useToSign`).

### Redis / Valkey Logical Databases

Use identical Redis database settings across the HTTP server and every worker process:

- With `redis://localhost:6379` or `redis://localhost:6379/`, RillPay separates data across databases `0`, `1`, `2`, and `3`.
- Set `REDIS_DB=0` (or `redis://localhost:6379/0`) to share a single database.
- Per-feature variables (`REDIS_DB_QUEUE`, `REDIS_DB_AUTH`, `REDIS_DB_LIMITS`, `REDIS_DB_CACHE`) override `REDIS_DB`.
- Startup fails if `REDIS_DB` conflicts with a database index in `REDIS_URL`, if indices have leading zeros or invalid values, or if `?db=` query parameters are present. Changing database indices routes new keys to the new index without migrating existing keys.

---

## RPC Selection and Quorum

### Default Public Quorum vs. Operator Overrides

- **Default (Public RPCs):** During `rillpay contracts import`, RillPay probes bundled public HTTPS endpoints in [`resources/rpc-seeds.json`](../resources/rpc-seeds.json) and selects up to **3 distinct domain groups** per chain supporting log queries. At runtime, gateways and workers also maintain up to **4 rotating read reserves** in memory from separate domain groups after verifying chain ID, deployed contracts, and live block height.
- **Operator Overrides (`RILLPAY_RPC_<chain_id>`):** Supply a space-separated list of URLs (for example `RILLPAY_RPC_8453="https://rpc1.example/key https://rpc2.example/key wss://ws1.example/key"`).
  - HTTPS and optional WSS are required for remote hosts; plain HTTP/WS is restricted to loopback and private IP ranges.
  - A single override URL grants that provider full trust; prefer at least two independent providers.
  - Import encrypts operator-supplied endpoints and credentials at rest in PostgreSQL under `$RILLPAY_STATE_DIR/rpc.key` and redacts key-like URL segments in the UI.
  - Re-run `rillpay contracts import` to rotate imported broadcast endpoints.

### Quorum Behavior

Critical reads start with two providers and fan out to additional providers on timeout, error, or disagreement:

- Balances and nonces require **exact agreement**.
- Block heights and gas quotes allow bounded variance; sweeps wait for fresh consensus.

### Dashboard Endpoint Roles & Discovery

Under **Treasury → Networks → Endpoints**, Owners can manage endpoint roles, toggle endpoints, and maintain a **Host Blocklist** (which blocks matching hosts from auto-discovery and manual additions). Changes propagate to all workers within seconds.

| Role | Behavior |
| --- | --- |
| **Monitoring Only** | Periodic health checks only (default for auto-discovered endpoints) |
| **Payments** | Preferred endpoints for payment verification reads and broadcasts |
| **Fallback** | Secondary endpoints used when preferred endpoints fail or disagree |
| **Real-time Subscription** | WebSocket (`wss://`) `newHeads` subscription that wakes the scanner immediately (head is always re-verified over HTTPS; polling continues on disconnect) |

- **Automatic** tags deployment defaults and rotating read reserves; manual role assignments persist across restarts and reserve refreshes.
- Transactions are broadcast **only** through imported HTTP endpoints (`Payments` first, then `Fallback`). Keep at least one imported sender in `Payments`, and retain at least two eligible providers on chains requiring quorum.
- With public RPC monitoring enabled, directory auto-discovery runs roughly every **15 minutes**. Dashboard-added endpoints can vote on public payment reads only after passing chain/height/deployment validation, receive at most one vote per domain group, and can never confirm a payment without an imported endpoint or verified reserve agreeing.

---

## Network Lifecycle & Confirmations

### Network Statuses

Configure each network under **Treasury → Networks**:

| Status | New Payments | Scanning & Settlement | Automatic Sweeps |
| --- | --- | --- | --- |
| **Enabled** | Accepted (enabled assets) | Active | Active |
| **Payments Paused** | Hidden from checkout | Active (existing addresses settle) | Active |
| **Disabled** | Hidden from checkout | Stopped | Stopped |

Newly imported live chains start **Disabled**. On first activation, the scanner anchors its cursor at the current confirmed block (skipping earlier history) before opening payments. Later pauses/re-activations resume from the saved cursor and catch up on missed blocks.

### Confirmation Policies

Configure policies per chain under **Treasury → Networks → Settings** (defaults come from [`resources/networks.json`](../resources/networks.json); existing deployments keep saved policies unless you click **Reset → Save**). Policy changes apply immediately, including to pending transfers.

- **Fixed Confirmations:** The inclusion block counts as confirmation `1`. Ethereum defaults to `12` confirmations. Single-sequencer Ethereum L2s (Arbitrum One, Base, Celo, Ink, Linea, Mantle, Optimism, Scroll, Unichain, World Chain, and X Layer) default to `1` confirmation (sequencer speed, prior to Ethereum L1 finality). Switch to `finalized` with supporting RPC providers for irreversible payouts.
- **Tagged Modes (`safe` / `finalized`):** Avalanche C-Chain, Berachain, BNB Smart Chain, Cronos, Gnosis, Monad, opBNB, Plasma, Polygon, Sei, and Sonic default to `finalized`. If an RPC node stops returning the requested tag, settlement waits for a working provider rather than downgrading safety.

---

## Assets, Exchange Rates & Sweeps

### Managing Accepted Assets

Use **Treasury → Networks → Assets** to toggle built-in presets or add/remove custom ERC-20 contracts. Enabling an asset requires prior authorization in the chain's on-chain `WalletRegistry` (via `Govern.s.sol`). Disabling checkout acceptance keeps existing balances eligible for sweeping.

### Exchange Rates

- The default [`currency-api`](https://github.com/fawazahmed0/exchange-api) feed updates daily. For volatile assets or tighter pricing, set `RATE_API_URL` to a compatible feed (where `<base>/<currency>.json` returns `{ "<currency>": { "<asset>": <units_per_currency>, ... } }`).
- Missing `USDT0` or `USDC.e` quotes automatically fall back to `USDT` or `USDC` market prices, respectively; each asset can also be given a manual **Fixed Rate** under **Treasury → Exchange Rates**.
- Set a fixed rate for assets absent from the feed (such as `XDAI`, or `OKB/USD` on X Layer for sweep fee estimation) before enabling them.

### Sweep Settings & Fee Wallets

Configure global sweep policies under **Treasury → Sweeps → Settings**:

- **Valuation Currency:** Currency used to value balances, thresholds, and gas fees (default: **USD**; uses your Exchange Rates feed).
- **Triggers:** Enable or tune **Batch value** (default **50**), **Single balance** (default **1,000**, immediate), **Balance count** (default **16**, range `1–64`), and **Max wait** (default **24 hours**, immediate). Any enabled rule starts a batch on that network.
- **Fee Cap (%):** Maximum estimated gas cost as a percentage of total sweep transaction value in the valuation currency (default: **1%**). Skipped for transactions containing an unpriced native coin or asset; set fixed rates to enforce caps on unpriced coins.
- **Fee Wallet Monitoring:** Each network sweeps from one executor wallet. RillPay estimates remaining sweep capacity and alerts below **20 sweeps** (configurable under **Treasury → Sweeps**; optionally mirrored to Telegram via `RILLPAY_TELEGRAM_BOT_TOKEN` / `RILLPAY_TELEGRAM_CHAT_ID`).

See [Automatic Sweep Engine](architecture.md#automatic-sweep-engine) for detailed batching, 5,000,000-gas splitting, and backoff mechanics.

---

## Dashboard Roles & Account Security

| Role | Permissions |
| --- | --- |
| **Owner** | Full access across all applications, treasury settings, review queue, and user invitations |
| **Operator** | Scoped to one application: view orders, create/close orders, trigger manual sweeps |
| **Viewer** | Read-only access scoped to one application |

- Owners issue **24-hour invitation links** from the dashboard.
- Every user can manage their password, WebAuthn **passkeys**, and **TOTP authenticator app** under **Security**.
- Changing a password requires the current password (plus a TOTP code if enabled) and immediately revokes all other sessions for that account.

---

## Webhooks

- Outbound webhooks follow [Standard Webhooks](https://www.standardwebhooks.com/) and retry failed deliveries up to **12 times over ~17 hours** with exponential backoff.
- Inspect or manually replay deliveries from an order/deposit account menu (**Webhook Deliveries**) or beside an individual transfer under **Payments**.
- Exhausted deliveries raise a dashboard alert. Updating an application's webhook URL pauses in-flight retries queued for the old URL.

---

## Backups & Upgrades

### What to Back Up Together

Always back up **PostgreSQL** and **`RILLPAY_STATE_DIR`** (Docker volumes `postgres-data` + `rillpay-state`) as a coordinated pair, plus your public `handoff.rillpay`:

| Artifact | Contains | Impact if Lost |
| --- | --- | --- |
| **PostgreSQL** | Orders, deposit accounts, receiver salts, ledger, migrations, encrypted RPC configs | Loss of receiver salt mappings and payment ledger |
| **`RILLPAY_STATE_DIR`** | `opaque` (auth server secret), `rpc.key` (RPC encryption key), optional `executor.json` (encrypted gas wallet) | Cannot decrypt stored RPC URLs or validate existing password verifiers |
| **Valkey (`valkey-data`)** | AOF persistence for active sessions, rate limits, widget tokens | Transient only; safe to recreate (users sign in again) |
| **`handoff.rillpay`** | Public `CREATE2` init codes & chain manifests | Required to expand onto new chains with identical addresses |

Back up any external executor keystore as well. Store its password separately and test recovery with `rillpay keystore address --path <file>`.

### Safe Server Upgrade Procedure

1. Take a fresh PostgreSQL backup (e.g., `pg_dump` or `pgBackRest` snapshot) and verify backup integrity.
2. Pull the new image tag and verify its OCI `org.opencontainers.image.revision` label and `--version` output:
   ```sh
   docker pull ghcr.io/akinokaede/rillpay:<version>
   docker image inspect ghcr.io/akinokaede/rillpay:<version> \
     --format 'revision={{ index .Config.Labels "org.opencontainers.image.revision" }} digest={{ index .RepoDigests 0 }}'
   docker run --rm --network none ghcr.io/akinokaede/rillpay:<version> --version
   ```
3. Pin the exact image digest in `.env` (`RILLPAY_IMAGE=ghcr.io/akinokaede/rillpay:<version>@sha256:…`), recreate the service (`docker compose up -d --no-deps --pull never --wait rillpay`), and verify `/health` and active networks (`rillpay contracts status --all`).

---

## Monitoring & Alerts

- **Health Check:** `GET /health` returns HTTP `200` with body `ok`.
- **Prometheus Metrics (`METRICS_ADDR`):** Disabled by default and never exposed on the public API port (`5173`). Set `METRICS_ADDR` (for example `127.0.0.1:9464` or `:9464` on an internal network) to serve `GET /metrics` on a dedicated listener across `rillpay all`, `rillpay serve`, and `rillpay worker <kind>`. Keep `METRICS_ADDR` internal — `/metrics` has no authentication.

### Exported Metric Families

- **HTTP API** — `rillpay_http_requests_total{method, route, status}` and `rillpay_http_request_duration_seconds{method, route}` (using matched route templates or `unmatched` so label cardinality stays bounded).
- **RPC & Quorum** — `rillpay_rpc_requests_total{chain, method, result}`, `rillpay_rpc_request_duration_seconds{chain, method}`, `rillpay_rpc_quorum_failures_total{chain, method}`, and `rillpay_rpc_nodes{chain, health}` (`healthy`, `degraded`, `down`).
- **Blockchain, Payments & Queues** — `rillpay_blocks_total`, `rillpay_block_lag`, `rillpay_scan_errors_total`, `rillpay_transfers_total`, `rillpay_sweeps_total`, `rillpay_jobs_total`, `rillpay_jobs_ready`, `rillpay_jobs_dead`, `rillpay_oldest_job_seconds`, and `rillpay_queue_errors_total`.
- **Process Resources** — `process_start_time_seconds`, and on Linux `process_cpu_seconds_total`, `process_resident_memory_bytes`, `process_virtual_memory_bytes`, and `process_open_fds`.

### Example Prometheus & Grafana Stack

The repository includes an optional Compose overlay ([`compose.observability.yaml`](../compose.observability.yaml)) and provisioned configs under [`deploy/observability/`](../deploy/observability/):

- Runs Prometheus and Grafana on an internal `metrics` Docker network (`rillpay` sets `METRICS_ADDR=:9464` internally without publishing port `9464` to the host).
- Provisions the **RillPay | Service Health** dashboard ([`deploy/observability/grafana/dashboards/service-health.json`](../deploy/observability/grafana/dashboards/service-health.json)) and alert rules ([`deploy/observability/grafana/provisioning/alerting/rules.json`](../deploy/observability/grafana/provisioning/alerting/rules.json)) with Telegram contact-point routing.

Set `GRAFANA_ADMIN_PASSWORD`, `GRAFANA_TELEGRAM_BOT_TOKEN`, and `GRAFANA_TELEGRAM_CHAT_ID` in `.env`, then start the stack:

```sh
docker compose -f compose.yaml -f compose.observability.yaml up -d
```

Grafana binds to `127.0.0.1:${GRAFANA_PORT:-3000}` by default; expose it only behind a private tunnel or authenticated proxy.

### Critical Log Signals

| Log Event | Meaning | Operator Action |
| --- | --- | --- |
| `Chain scan delayed` | Scanner head is falling behind network tip | Inspect RPC latency/errors under **Treasury → Networks → Endpoints** |
| `RPC_DISAGREEMENT` | Two quorum endpoints returned conflicting data | Payments pause on that chain until consensus resumes; inspect failing/stale endpoints |
| `CHAIN_REORG` | A previously settled block was replaced on-chain | Scanning halts on that chain; audit affected orders manually before resuming |

---

## Local Devnet Operations

`pnpm dev` (development) and `pnpm start` (release build) boot a self-contained local cluster with 23 Anvil chains (`contracts/script/Devnet.s.sol`), PostgreSQL, and Redis/Valkey:

| Service | Local Endpoint |
| --- | --- |
| Web UI | `http://localhost:5173` |
| API (development) | `http://127.0.0.1:17890` |
| Redis / Valkey | `127.0.0.1:16379` |
| Anvil Chains (23) | Per-chain ports in [`resources/devnets.json`](../resources/devnets.json) on `127.0.0.1` |
| PostgreSQL | Private temporary Unix socket |

- State persists in `.local/devnet` (manifests such as `network.json` for Ethereum `18545` and `base.json` for Base `18546`).
- `pnpm test:local` runs an isolated cluster under `$TMPDIR` (web `15173`, API `27890`, Redis `26379`, Anvil ports `+10000`) and cleans it up on exit.

### Managing Local Devnet Contracts

To exercise `GovernScript` against a running local Anvil chain (never use these Anvil accounts on real networks):

```sh
RPC=http://127.0.0.1:18545
SENDER=0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266
REG=$(jq -r .registry .local/devnet/network.json)
FAC=$(jq -r .factory .local/devnet/network.json)
EXEC=$(jq -r .executor .local/devnet/network.json)

cd contracts

# Inspect chain registry status
forge script script/Govern.s.sol:GovernScript --rpc-url "$RPC" \
  --sig 'status(address,address,address)' "$REG" "$FAC" "$EXEC"

# Pause sweeps
forge script script/Govern.s.sol:GovernScript --rpc-url "$RPC" \
  --broadcast --unlocked --sender "$SENDER" \
  --sig 'setPaused(address,address,bool,bool)' "$REG" "$EXEC" true false

# Deploy a fresh local WalletRegistry implementation and upgrade the proxy
forge script script/Govern.s.sol:GovernScript --rpc-url "$RPC" \
  --broadcast --unlocked --sender "$SENDER" \
  --sig 'upgradeRegistry(address,address,address,bool)' \
  "$REG" "$EXEC" 0x0000000000000000000000000000000000000000 false
```
