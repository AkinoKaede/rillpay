# Production Deployment & Contract Lifecycle

RillPay separates **on-chain contract administration** from the **online payment gateway**:

- **Operator Workstation** — Uses Foundry (`forge` / `cast`) with hardware wallets (`--ledger`, `--trezor`), encrypted keystores (`--account`), or Safe multisig transaction batches to deploy, configure, govern, and upgrade contracts.
- **Gateway Server** — Runs the `rillpay` Rust binary (or Docker container) alongside PostgreSQL 19 and Valkey 9 / Redis. It never holds deployer or contract owner keys; it only imports a public `handoff.rillpay` manifest and can use an Ethereum V3 keystore or KMS for its gas-only executor.

> [!WARNING]
> `rillpay` defaults to `RILLPAY_MODE=live`. Never use Anvil test accounts or private keys on real networks. Review the [security model and limits](architecture.md#security-model-and-limits) before going live.

---

## 1. Prepare Addresses & Keys

Before deploying contracts:

1. **Registry Owner (`SAFE`)** — Deploy or designate a **Safe multisig** at the **exact same address** on every target chain. Using one owner address across chains ensures identical `CREATE2` proxy and receiver addresses everywhere. *(If deploying with a plain EOA owner instead of a contract wallet, you must explicitly pass `RILLPAY_EOA_OWNER=true`.)*
2. **Treasury Destinations (`TREASURY`)** — Choose 1 to 32 distinct destination addresses per chain where swept funds will land.
3. **Online Sweep Executor (`EXECUTOR`)** — Create a dedicated Ethereum V3 keystore on the sweep server or configure a KMS signer. Only its **public address** is needed on the workstation; fund it with a small amount of native gas on each chain.
4. **Deployer Account** — Fund a workstation signer (hardware wallet or `cast wallet import deployer --interactive`) with native gas on each chain to pay contract deployment fees. It retains no permissions after deployment.

For a new local executor, provision a random password in a private file outside the state directory. Run these commands as the gateway user. Without a password source the offline CLI prompts on a terminal.

```sh
export RILLPAY_EXECUTOR_KEYSTORE_PASSWORD_FILE=/run/secrets/executor.password
rillpay keystore new --output /var/lib/rillpay/executor.json
rillpay keystore address --path /var/lib/rillpay/executor.json
```

Use the returned address as `EXECUTOR`. For Docker, follow steps 1–3 of [Docker Compose](#docker-compose) below to create the wallet in the persistent volume. For an existing wallet, [import the same executor](operations.md#executor-keystore-and-migration) before upgrading.

---

## 2. Deploy Contracts with Foundry

Run all Foundry commands from the `contracts/` directory so relative paths match `contracts/foundry.toml`:

```sh
cd contracts
forge soldeer install
```

### Fresh Multi-Chain Deployment

`script/Deploy.s.sol` compiles directly from `src/RillPay.sol` and deploys through Nick's deterministic `CREATE2` factory (`0x4e59b44847b379578588920ca78fbf26c0b4956c`):

```sh
export RILLPAY_OWNER="$SAFE"
export RILLPAY_EXECUTOR="$EXECUTOR"

# 1. Run preflight checks (CREATE2 factory, Safe bytecode, Cancun TSTORE/TLOAD) and print predicted addresses
forge script script/Deploy.s.sol:DeployScript \
  --rpc-url "$ETH_RPC" \
  --sig 'plan()'

# 2. Broadcast deterministic deployment on each target chain
#    (replace `--account deployer` with `--ledger` or `--trezor` for hardware signers)
forge script script/Deploy.s.sol:DeployScript \
  --rpc-url "$ETH_RPC" --broadcast --account deployer

forge script script/Deploy.s.sol:DeployScript \
  --rpc-url "$BASE_RPC" --broadcast --account deployer
```

Re-running `DeployScript` after a partial failure skips already-deployed steps cleanly (or pass Foundry's `--resume` flag to continue an interrupted broadcast).

### Expanding an Existing Deployment to New Chains

Because `CREATE2` addresses depend on the exact creation bytecode of the original deployment, **do not recompile from modified source when adding a new chain to an existing cluster**. Instead, replay the exact 5 init codes stored in your backed-up `handoff.rillpay` (this works for both new deployments and existing `v1` production clusters):

```sh
# 1. Deploy onto the new chain using the exact init codes from your existing handoff
RILLPAY_HANDOFF=../handoff.rillpay \
  forge script script/Deploy.s.sol:DeployScript \
  --rpc-url "$NEW_CHAIN_RPC" --broadcast --account deployer

# 2. Configure wallets & assets on the new chain (Section 3), then build an expanded handoff
forge script script/Deploy.s.sol:DeployScript --json \
  --sig 'handoffFrom(string,uint256[])' \
  ../handoff.rillpay '[1,8453,137]' \
  | jq -rs 'map(select(type == "object" and has("logs")))[0].logs[0]' \
  | jq . > ../handoff-expanded.rillpay
```

Then run `rillpay contracts import handoff-expanded.rillpay --owner "$SAFE"` on the server (Section 4). Repeat imports preserve existing start blocks and active network settings while adding the new chain in **Disabled** state.

---

## 3. Configure the Registry (Wallets & Assets)

[`contracts/script/Govern.s.sol`](../contracts/script/Govern.s.sol) handles all post-deployment governance and supports two execution modes via its trailing `exportSafe` boolean:

- **Safe Multisig (`exportSafe = true`, omit `--broadcast`)** — Simulates the calls as the current on-chain `owner()` and outputs a **Safe Transaction Builder v1.0** JSON batch for review and multisig signing.
- **Direct Signer (`exportSafe = false`, pass `--broadcast` + `--ledger`/`--trezor`/`--account`)** — Broadcasts directly from the owner account.

### Export Safe Batches for Wallets & Preset Assets

Repeat for each chain (replacing `$ETH_RPC` and the numeric catalog chain ID `1` with `8453` for Base, `137` for Polygon, etc.):

```sh
# Export treasury destination wallet batch (1 to 32 distinct addresses)
forge script script/Govern.s.sol:GovernScript \
  --rpc-url "$ETH_RPC" --json \
  --sig 'setWallets(address,address,address,address[],bool,bool)' \
  "$REGISTRY" "$FACTORY" "$EXECUTOR" "[$TREASURY]" false true \
  | jq -rs 'map(select(type == "object" and has("logs")))[0].logs[0]' \
  > ../ethereum-wallets.json

# Export preset asset approval batch (empty "" enables all built-in presets for that chain)
forge script script/Govern.s.sol:GovernScript \
  --rpc-url "$ETH_RPC" --json \
  --sig 'syncAssets(address,address,uint256,string,string,bool)' \
  "$REGISTRY" "$EXECUTOR" 1 "" "" true \
  | jq -rs 'map(select(type == "object" and has("logs")))[0].logs[0]' \
  > ../ethereum-assets.json
```

**Notes on wallet & asset governance:**

- **Multiple treasury wallets:** Pass `[$WALLET_A,$WALLET_B]` (up to 32 unique addresses). Each wallet receives an equal statistical share of randomly derived receivers.
- **EIP-7702 delegation check:** `setWallets` rejects destinations with EIP-7702 delegated code unless you review the delegation and pass `allowDelegated = true`.
- **Filtering preset tokens:** Pass a comma-separated list as `tokenFilter` (for example `"USDC,USDT,USDT0,USDS,DAI"` on OP Mainnet `10`). Existing approvals are additive. Include `USDC.e` explicitly where bridged USDC is listed.
- **Token contract variants:** `syncAssets` validates on-chain ERC-20 `decimals()` against [`resources/asset-seeds.json`](../resources/asset-seeds.json). Arbitrum and Polygon list migrated Tether once as `USDT0`; Base, OP Mainnet, and X Layer distinguish `USDT` and `USDT0` by contract address.
- **Single asset / native coin:** Use `setAsset(registry, executor, token, enabled, exportSafe)` with `0x0000000000000000000000000000000000000000` for the chain's native currency.

### Ongoing Governance & UUPS Upgrades

All administrative actions are available on `GovernScript`:

| Action | Signature |
| --- | --- |
| Inspect live chain status | `status(address registry, address factory, address executor)` |
| Update treasury wallets | `setWallets(address registry, address factory, address executor, address[] wallets, bool allowDelegated, bool exportSafe)` |
| Allow preset assets | `syncAssets(address registry, address executor, uint256 catalogChainId, string tokenFilter, string localManifestJson, bool exportSafe)` |
| Allow / revoke one asset | `setAsset(address registry, address executor, address token, bool enabled, bool exportSafe)` |
| Pause / resume sweeps | `setPaused(address registry, address executor, bool paused, bool exportSafe)` |
| Start 2-step ownership transfer | `transferOwnership(address registry, address executor, address newOwner, bool exportSafe)` |
| Complete 2-step ownership transfer | `acceptOwnership(address registry, address executor, bool exportSafe)` |
| Upgrade `WalletRegistry` UUPS logic | `upgradeRegistry(address registry, address executor, address implementation, bool exportSafe)` |
| Upgrade `PaymentFactory` UUPS logic | `upgradeFactory(address registry, address factory, address executor, address implementation, bool exportSafe)` |

**Performing a UUPS upgrade on a Safe multisig:**

1. Verify ERC-7201 storage layout compatibility before deploying:
   ```sh
   forge inspect src/RillPay.sol:WalletRegistry storageLayout
   ```
2. Deploy the new implementation contract (`WalletRegistry` or `PaymentFactory`) on the target chain (e.g., via `forge create`).
3. Export a Safe upgrade batch pointing at the deployed implementation address:
   ```sh
   forge script script/Govern.s.sol:GovernScript \
     --rpc-url "$ETH_RPC" --json \
     --sig 'upgradeRegistry(address,address,address,bool)' \
     "$REGISTRY" "$EXECUTOR" "$NEW_IMPL" true \
     | jq -rs 'map(select(type == "object" and has("logs")))[0].logs[0]' \
     > ../ethereum-upgrade-registry.json
   ```
4. Execute the batch in Safe Transaction Builder, then verify with `rillpay contracts status --chain ethereum`.

Upgraded proxies do **not** require rebuilding or registering bytecode hashes in the `rillpay` server binary — the gateway verifies `proxiableUUID()`, `upgradeKind()`, and `rillPayComponent()` dynamically on-chain.

---

## 4. Export & Verify the Public Handoff

After executing the deployment and initial Safe configuration batches on every chain, build the self-contained public `handoff.rillpay` from Foundry's broadcast artifacts under `contracts/broadcast/Deploy.s.sol/`:

```sh
cd contracts
forge script script/Deploy.s.sol:DeployScript --json \
  --sig 'handoff(uint256,address,address,uint256[])' \
  1 "$SAFE" "$EXECUTOR" '[1,8453]' \
  | jq -rs 'map(select(type == "object" and has("logs")))[0].logs[0]' \
  | jq . > ../handoff.rillpay
```

You can verify `handoff.rillpay` directly from your workstation before copying it to the server (no database or `RILLPAY_STATE_DIR` required for `--file` checks):

```sh
RILLPAY_RPC_1="$ETH_RPC" RILLPAY_RPC_8453="$BASE_RPC" \
  rillpay contracts verify --file handoff.rillpay --owner "$SAFE"
```

Keep a durable backup of `handoff.rillpay` alongside your PostgreSQL backups so future chains can replay identical `CREATE2` addresses.

---

## 5. Run the Gateway

### Docker Compose

The included [`compose.yaml`](../compose.yaml) runs PostgreSQL 19, Valkey 9, and the hardened `rillpay` container (read-only root filesystem, dropped Linux capabilities, non-root UID `10001`, loopback-only port binding). Use a dedicated Compose project per live deployment.

1. **Create `.env`** from [`.env.example`](../.env.example):

   ```sh
   cp .env.example .env
   chmod 600 .env
   ```

   Edit `.env` to set:
   - `RILLPAY_ORIGIN=https://pay.example.com` (public HTTPS origin, no trailing slash)
   - `POSTGRES_PASSWORD` and `VALKEY_PASSWORD` (generate each separately with `openssl rand -hex 32`)
   - `RILLPAY_IMAGE=ghcr.io/akinokaede/rillpay:<version>` (or pin by digest `ghcr.io/akinokaede/rillpay:<version>@sha256:…`; omit to build locally)

2. **Pull (or build) the image and start backing services:**

   ```sh
   docker compose pull rillpay   # or: docker compose build rillpay
   docker compose up -d --wait postgres valkey
   ```

3. **Configure a local sweep signer** if this host will send sweeps using a keystore. Provision `/secure/executor.password` on the host with a unique random password, owned by UID `10001` and mode `0400`. Set `RILLPAY_EXECUTOR_KEYSTORE_PASSWORD_FILE=/run/secrets/executor.password` in `.env` and mount the file separately in `compose.override.yaml`:

   ```yaml
   services:
     rillpay:
       volumes:
         - /secure/executor.password:/run/secrets/executor.password:ro
   ```

   For a new deployment, create the wallet once. For an existing deployment use the [migration procedure](operations.md#executor-keystore-and-migration) or install the previously created encrypted file in the volume with mode `0600`.

   ```sh
   docker compose run --rm rillpay keystore new --output /var/lib/rillpay/executor.json
   docker compose run --rm rillpay keystore address --path /var/lib/rillpay/executor.json
   ```

4. **Import and verify `handoff.rillpay`:**

   Place `handoff.rillpay` in the Compose directory (readable by UID `10001`). Pass optional private RPC overrides via `-e RILLPAY_RPC_<chain_id>` before the service name:

   ```sh
   chmod 644 handoff.rillpay
   docker compose run --rm \
     -v "$PWD/handoff.rillpay:/handoff.rillpay:ro" \
     rillpay contracts import /handoff.rillpay --owner "$SAFE"

   docker compose run --rm rillpay contracts status --all
   ```

   Compare the fingerprint, contract addresses, destination wallets, and executor balance against your workstation output.

5. **Start the gateway and verify health:**

   ```sh
   docker compose up -d --no-build --wait
   curl -fsS http://127.0.0.1:5173/health
   ```

### Standalone Binary and Worker Roles

Download a release archive from [GitHub Releases](https://github.com/AkinoKaede/rillpay/releases), verify `sha256sum --check SHA256SUMS`, or build locally with `pnpm build` (`target/release/rillpay`).

1. **Import the deployment** (first connection initializes the PostgreSQL schema atomically):

   ```sh
   export DATABASE_URL="postgresql://rillpay:<password>@127.0.0.1:5432/rillpay"
   export RILLPAY_STATE_DIR="/var/lib/rillpay"
   # Only for hosts using a local executor:
   export RILLPAY_EXECUTOR_KEYSTORE_FILE="$RILLPAY_STATE_DIR/executor.json"
   export RILLPAY_EXECUTOR_KEYSTORE_PASSWORD_FILE=/run/secrets/executor.password

   rillpay contracts import handoff.rillpay --owner "$SAFE"
   rillpay contracts status --all
   ```

2. **Run all roles in one process:**

   ```sh
   export REDIS_URL="redis://:<password>@127.0.0.1:6379/"
   export RILLPAY_ORIGIN="https://pay.example.com"
   rillpay all
   ```

3. **Or scale horizontally with split process roles** (set identical `DATABASE_URL`, `REDIS_URL`, `RILLPAY_STATE_DIR`, and `RILLPAY_ORIGIN` across all processes):

   ```sh
   rillpay serve
   rillpay worker scanner
   rillpay worker dispatcher
   rillpay worker webhooks
   rillpay worker sweeps
   rillpay worker pricing
   ```

---

## 6. Reverse Proxy & Post-Install Steps

1. **Terminate TLS in front of `127.0.0.1:5173`** (or your configured `RILLPAY_PORT`).
   - **Overwrite `X-Forwarded-For`** on every incoming request — rate limiting and application IP allowlists depend on it.
   - **Keep `METRICS_ADDR` off public interfaces** — `/metrics` is not served on the public API port (`5173`). When enabling Prometheus metrics via `METRICS_ADDR`, bind it to loopback, a private management IP, or an internal Docker network because `/metrics` has no authentication.
   - Ensure `RILLPAY_ORIGIN` matches the exact public `https://` scheme, hostname, and non-default port; WebAuthn passkeys, API signatures, and checkout links are bound to it.
2. **Create the Owner account** immediately before opening public traffic, and enroll a passkey and/or TOTP authenticator under **Security**.
3. **Enable networks & assets:** Newly imported chains start **Disabled**. Under **Treasury → Networks**, enable each chain you want to accept, configure RPC endpoints and confirmation policies, choose accepted assets under **Assets**, and configure automatic sweeps under **Treasury → Sweeps → Settings**.
4. **End-to-end smoke test:** Fund the executor wallet, run a small live payment and sweep on each enabled chain, and confirm webhook delivery before opening to customers.
