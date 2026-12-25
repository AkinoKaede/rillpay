# Operations

## Local Services

`pnpm dev` and `pnpm start` run every service on this computer.

| Service            | Local endpoint           |
| ------------------ | ------------------------ |
| Web app            | HTTP port `5173`         |
| API in development | HTTP port `17890`        |
| Redis              | 127.0.0.1:16379          |
| Anvil              | [Per-network ports](../resources/devnets.json) on 127.0.0.1 |
| PostgreSQL         | Private Unix socket      |

The database, chain state, contract addresses, sign-in keys and RPC keys live in `.local/devnet`. Back it up and move it as a whole. PostgreSQL uses a private temporary socket directory so long checkout paths work. Cargo's configured target directory determines where the launcher finds the binary.

`pnpm test:local` starts a separate cluster under the system temporary directory. Its web app uses port `15173`, API `27890`, Redis or Valkey `26379` and Anvil uses each network's port plus 10,000. The launcher checks the ports before deployment and removes the test data on exit.

## Go Live

Run the live CLI on your workstation. It needs the RillPay binary for that machine, a local state directory and access to the selected chains. You can prepare the server and PostgreSQL later. `RILLPAY_MODE=local` selects the development simulator. Use live mode on your workstation to target real chains.

### Deploy from your workstation

Use one Safe address on every target network. Give the deployer enough native currency for deployment. Choose a separate online executor for sweep gas and keep its key on the sweep host. Only its public address is needed here. Use hex key files with mode `0600`.

```sh
export RILLPAY_MODE=live
export RILLPAY_STATE_DIR="$HOME/.rillpay"
export RILLPAY_DEPLOYER_KEY_FILE=/secure/deployer.key
rillpay contracts plan --chain ethereum --chain base --owner "$SAFE" --executor "$EXECUTOR"
rillpay contracts deploy --chain ethereum --chain base --owner "$SAFE" --executor "$EXECUTOR"
```

Set `SAFE`, `EXECUTOR` and `TREASURY` to your addresses. A plain wallet owner requires `--eoa-owner`. The CLI checks the CREATE2 factory, transient storage, existing code and owner before sending. Gas estimates include a proxy allowance when its dependencies are pending. Check the deployer balance on each chain. Running the same command after an interruption checks the saved transactions and existing code before continuing.

Choose networks explicitly. For deployment, `--all` targets the union of saved and configured chains, or the whole embedded catalog when both are empty. For management it targets saved deployments. Each chain settles independently.

The local journal `deployment.rillpay` pins the initial bytecode, owner, executor, contract addresses, network start blocks and transaction hashes. Keep it to add chains later. Run `deploy --chain arbitrum` with the original directory, configure the new registry, export and import again. The same receiver salt gives the same address across these deployments.

### Configure the registry

For a Safe, generate separate batches for each chain. Review and execute them in Safe Transaction Builder. Repeat for Base and each additional network.

```sh
rillpay contracts wallets set --chain ethereum --wallet "$TREASURY" --export-safe > ethereum-wallets.json
rillpay contracts assets sync --chain ethereum --export-safe > ethereum-assets.json
```

For multiple destinations repeat `--wallet`, for example `--wallet "$FIRST" --wallet "$SECOND"`. Each distinct wallet has the same chance of receiving a balance. Review any EIP-7702 delegation before using `--allow-delegated`. For a plain owner, set `RILLPAY_OWNER_KEY_FILE` on your workstation and omit `--export-safe` to sign directly.

`assets sync` checks the decimals of the built-in tokens and allows missing entries for sweeping. Choose the assets to accept in **Treasury → Networks → Assets**. Fund the executor on each chain and enable automatic sweeps in **Treasury → Sweeps → Settings** if desired.

**Batch Threshold (USD)** applies to the combined eligible balances on each network. For example, five $10 balances on one network meet a $50 threshold. The worker also checks for 16 eligible balances, large balances and balances waiting 24 hours. A balance without a USD price can trigger a sweep after the configured wait (5 minutes by default).

**Fee Cap (%)** limits the estimated fee to a percentage of the transaction value (1% by default). Upgrades retain the saved percentage and ignore the old Gwei limit. If the native coin or any asset in the batch lacks a USD rate, the worker skips this check for that transaction. Set fixed USD rates for coins missing from your feed to enforce the cap. See [sweep timing and batching](architecture.md#sweeps).

For a stablecoin-only approval batch use `rillpay contracts assets sync --chain optimism --tokens USDC,USDT,USDT0,USDS,DAI --export-safe`. The Node CLI accepts the same filter. Each chain selects matching presets, and a chain with no matches returns an error. Existing permissions are additive. Include `USDC.e` explicitly to authorize that bridged token on networks where it is listed.

The asset catalog identifies tokens by chain and contract. Arbitrum and Polygon list the migrated Tether contract once as USDT0. Base lists the Stargate-bridged USDT0 separately from its standard bridged USDT. On OP Mainnet and X Layer, USDT and USDT0 also have different contracts. Rates use a direct feed quote when available. Missing USDT0 or USDC.e quotes fall back to the market price of USDT or USDC respectively. Each variant can have its own fixed rate. X Layer needs an OKB/USD rate for automatic sweep cost estimates.

### Hand off the deployment

```sh
rillpay contracts verify --all
rillpay contracts export -o handoff.rillpay
```

Export requires configured wallets and an unpaused registry. Keep the export fingerprint. Transfer the public file and the appropriate server binary to the server. Keep deployment and ownership keys on the workstation. The executor key is provisioned independently.

For a container deployment, follow [Docker Compose](#docker-compose) to import the handoff. For a native server, use a fresh production database, a private state directory and your original Safe address. Set `DATABASE_URL` before importing. The first connection creates the schema in a single transaction. Redis is needed when starting the service.

```sh
export RILLPAY_STATE_DIR=/var/lib/rillpay
export RILLPAY_EXECUTOR_KEY_FILE=/secure/executor.key
rillpay contracts import handoff.rillpay --owner "$SAFE"
rillpay contracts status --all
```

Check the fingerprint, wallets, balances and chain list against the workstation. Import rebuilds the expected addresses from the embedded release, checks runtime code, both ERC-1967 implementation slots, receiver predictions and recorded receipts on the target chains, then records the deployment and encrypted RPC endpoints in PostgreSQL in one transaction. Repeat imports preserve start blocks and added networks. Restart the gateway and workers to pick up changes. Newly imported networks start disabled. Enable each network under **Treasury → Networks** when ready to accept payments. Create the dashboard owner before opening public access. Test a small payment and sweep on each chain.

Back up PostgreSQL and the server state directory together. Existing deposit accounts depend on the receiver salts and account mappings in PostgreSQL. The public handoff contains deployment information only.

### RPC selection

By default, the CLI probes the bundled public HTTPS endpoints and selects up to three distinct domain groups that serve the chain and support log queries. For each public network the gateway and workers maintain up to four additional read providers in memory. They select separate domain groups from the same bundled list, check the deployment and compare live heights before admission. The pool refreshes automatically. Re-import to replace the original endpoints used for broadcasting.

Critical reads start with two providers and ask additional providers on delay, failure or disagreement. Balances and nonces require exact agreement. Heights and gas quotes allow bounded differences. If a gas quote is unavailable, the dashboard can still show the executor balance. Sweeps wait for fresh agreement. Public providers can throttle requests or share infrastructure.

Optionally set `RILLPAY_RPC_8453` to a space-separated list of provider URLs for Base, or use the corresponding numeric chain ID for another network. These are trusted operator overrides. A single override gives that provider full trust. Prefer independent providers. Use HTTPS, with optional WSS. Plain HTTP and WS are restricted to loopback or private IPs. Credentials stay on their respective machines. Import saves server overrides encrypted under `rpc.key`.

Under **Treasury → Networks → Endpoints**, owners can change an endpoint's role or turn it off. The gateway applies each change on save and other workers pick it up within a few seconds. The source identifies how the address entered the list. **Built-in** addresses ship with RillPay, **Manually Added** addresses come from the operator, and **Auto-discovered** addresses come from public directories. With public RPC monitoring enabled, discovery runs about every 15 minutes. Newly discovered addresses start in Monitoring Only.

| Role            | Use                                                        |
| --------------- | ---------------------------------------------------------- |
| Monitoring Only | Health checks                                              |
| Payments        | Preferred for payment reads                                |
| Fallback        | Used after preferred endpoints                             |
| Real-time Subscription | Wake the scanner when a WebSocket reports a new block |

**Automatic** marks the deployment defaults and rotating read reserves. Manual role changes, including Monitoring Only, take precedence across restarts and reserve refreshes. Turning an endpoint off stops its checks and removes it from routing. WebSocket endpoints offer Real-time Subscription and Monitoring Only. On public networks the gateway checks the chain ID and tests the new block subscription before using an added WSS endpoint. The scanner verifies the head over HTTPS and continues polling when subscriptions disconnect.

Transactions are broadcast through imported HTTP endpoints, with Payments first and Fallback next. Keep at least one imported sender enabled for Payments. Networks that require two providers must retain two eligible providers even when temporary reserves rotate out. A rejected batch leaves all selected nodes as they were.

Additional endpoints can vote on payment reads on public RPC networks. They need HTTPS and a public address. You can assign roles to several addresses from the same provider. Each domain group gets one vote per read, with eligible imported endpoints and verified reserves taking precedence over added addresses. RillPay checks the chain, block height and deployed contracts before admission and again when re-enabling payment endpoints. Networks with `RILLPAY_RPC_<chain>` overrides use their imported endpoints for payments. Parts of the address that look like a key are stored encrypted under `rpc.key` and never shown again. The **Host Blocklist** keeps matching hosts out of discovery and new entries.

The gateway loads live networks from PostgreSQL. Verification uses the original owner to derive deployment addresses and the current registry owner for authorization. Each active implementation must match a runtime supported by the CLI release. Pin reviewed runtime changes in the verifier before upgrading production. Preserve the original CREATE2 plan for additional networks.

## Docker Compose

The [Compose file](../compose.yaml) runs the gateway and all workers in one container, alongside PostgreSQL 19 and Valkey 9. Use a separate project for each live deployment. Complete the [workstation steps](#go-live) first. The gateway requires an imported deployment before it can start.

In the repository root or an extracted release, copy [`.env.example`](../.env.example) to `.env` and restrict it to the operator with `chmod 600 .env`. Set `RILLPAY_ORIGIN` to the public HTTPS origin. Run `openssl rand -hex 32` twice to generate separate URL-safe values for `POSTGRES_PASSWORD` and `VALKEY_PASSWORD`.

For a published image, set `RILLPAY_IMAGE` to the workstation release, for example `ghcr.io/akinokaede/rillpay:0.1.0`, and run `docker compose pull rillpay`. To build from a source checkout, leave `RILLPAY_IMAGE` unset and run `docker compose build rillpay`.

Start the backing services. If this server will submit sweeps, copy its executor key into the private state volume before import. The following command creates the file once as the image user (UID 10001). Keep the deployer and owner keys on the workstation.

```sh
docker compose up -d --wait postgres valkey
docker compose run --rm -T --entrypoint sh rillpay -ec \
  'umask 077; set -C; cat > "$RILLPAY_STATE_DIR/executor.key"' < /secure/executor.key
```

Place the public `handoff.rillpay` in the current directory and set `SAFE` to the original owner address. Make the public file readable by the container. For private RPC providers, pass the corresponding environment variables to `docker compose run`, for example `-e RILLPAY_RPC_8453` before the service name.

```sh
chmod 644 handoff.rillpay
docker compose run --rm -v "$PWD/handoff.rillpay:/handoff.rillpay:ro" \
  rillpay contracts import /handoff.rillpay --owner "$SAFE"
docker compose run --rm rillpay contracts status --all
```

Compare the import fingerprint and chain status with the workstation. Then start the service.

```sh
docker compose up -d --no-build --wait
curl -fsS http://127.0.0.1:5173/health
```

The image listens on `0.0.0.0:5173` inside the container. Compose publishes the gateway on host loopback only. If you change `RILLPAY_PORT`, use that port for the health check above and your reverse proxy. Configure the proxy to overwrite `X-Forwarded-For` and block public access to `/metrics`. Restrict access to the operator until you create the dashboard owner.

Back up `postgres-data` and `rillpay-state` together. The latter holds `rpc.key`, `opaque` and any installed `executor.key`. Valkey persists its append-only log in `valkey-data`. Use `docker compose down` to stop the stack and retain the volumes.

## Run the Binary Yourself

With your own PostgreSQL, Redis and deployed contracts, you only need `target/release/rillpay`:

```sh
export DATABASE_URL=postgres://…
export REDIS_URL=redis://127.0.0.1:6379/
export RILLPAY_STATE_DIR=/var/lib/rillpay
export RILLPAY_ORIGIN=https://pay.example.com
rillpay all
```

The state directory holds the sign-in and RPC keys that RillPay creates, plus the executor key when using the default path.

To split the work, start one process for each role.

```sh
rillpay serve
rillpay worker scanner
rillpay worker dispatcher
rillpay worker webhooks
rillpay worker sweeps
rillpay worker pricing
```

Set the same `RILLPAY_ORIGIN` on all processes, matching the browser and application API origin. Use HTTPS for public deployments. Passkeys are scoped to the hostname.

The server listens on 127.0.0.1 by default. A reverse proxy in front of it must overwrite `X-Forwarded-For`, because rate limits and IP allowlists rely on it. It must also block `/metrics`, which has no sign-in.

## Environment Variables

The contract CLI also accepts `RILLPAY_DEPLOYER_KEY_FILE`, `RILLPAY_OWNER_KEY_FILE` and the [per-chain RPC overrides](#rpc-selection).

| Variable                                                 | Default                                         | Purpose                                                                                                                                  |
| -------------------------------------------------------- | ----------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `DATABASE_URL`                                           | Required                                        | PostgreSQL connection                                                                                                                    |
| `REDIS_URL`                                              | Required                                        | Redis or Valkey connection with an optional database path                                                                                |
| `REDIS_DB`                                               | URL database or per-feature defaults            | Shared logical database                                                                                                                  |
| `REDIS_DB_QUEUE`                                         | `0`                                             | Job notifications                                                                                                                        |
| `REDIS_DB_AUTH`                                          | `1`                                             | Sessions, sign-in challenges, invitations and request nonces                                                                             |
| `REDIS_DB_LIMITS`                                        | `2`                                             | Rate limits                                                                                                                              |
| `REDIS_DB_CACHE`                                         | `3`                                             | Exchange rate refresh locks and chain heads                                                                                              |
| `RILLPAY_MODE`                                           | `live`                                          | `live` for real networks, `local` for Anvil test networks                                                                                |
| `RILLPAY_STATE_DIR`                                      | Required. `.local/devnet` in local mode         | Contract addresses and keys                                                                                                              |
| `RILLPAY_EXECUTOR_KEY_FILE`                              | `executor.key` in the state directory           | Key that pays sweep gas, with mode `0600`. Without one, payments settle but sweeps cannot be sent                                        |
| `RILLPAY_ORIGIN`                                         | Required. `http://localhost:5173` in local mode | Public HTTPS origin with a DNS hostname and optional port. Used for links, API signatures, browser origin checks, passkeys and Turnstile |
| `RILLPAY_HTTP_HOST`                                      | `127.0.0.1`                                     | Listening IP address. Local launchers use loopback                                                                                       |
| `RILLPAY_HTTP_PORT`                                      | `5173`, or `17890` in development               | Listening port                                                                                                                           |
| `RILLPAY_SWEEP_WAIT_SECS`                                | `300`                                           | How long a balance waits for others to join its sweep                                                                                    |
| `RATE_API_URL`                                           | @fawazahmed0/currency-api via jsDelivr          | Base URL for automatic rates. RillPay appends the lowercase currency code and `.json`, for example `vnd.json`.                           |
| `TURNSTILE_SITE_KEY`, `TURNSTILE_SECRET_KEY`             | Off                                             | Cloudflare Turnstile on sign-in. Set both                                                                                                |
| `RILLPAY_TELEGRAM_BOT_TOKEN`, `RILLPAY_TELEGRAM_CHAT_ID` | Off                                             | Fee wallet alerts in Telegram                                                                                                            |
| `RUST_LOG`                                               | `rillpay=info`                                  | Log level                                                                                                                                |

`pnpm dev` and `pnpm start` use local mode and set the database, Redis and state directory for you.

### Redis Databases

Use the same settings for the API and all workers. With `redis://localhost:6379` or `redis://localhost:6379/`, RillPay uses the four defaults above. Set `REDIS_DB=0` or use `redis://localhost:6379/0` to share database 0. A per-feature setting takes precedence over the shared database.

For example, to put the cache in database 7 and everything else in database 6, set

```sh
export REDIS_DB=6
export REDIS_DB_CACHE=7
```

Blank overrides count as unset. Use nonnegative decimal indices without leading zeros. RillPay rejects conflicting `REDIS_DB` and URL indices, invalid indices and `?db=` query parameters at startup. Changing a database setting directs new connections to that database. Existing keys stay in the previous database.

## Contracts and Wallets

The Node CLI uses live networks by default. For simulator commands below, run `export RILLPAY_MODE=local` in the terminal where you issue them.

For live deployments, see [Go Live](#go-live). For live management with the Node CLI, point `RILLPAY_STATE_DIR` at the workstation directory containing `deployment.rillpay` and set `RILLPAY_RPC_<chain ID>` for each network.

`pnpm dev` deploys the contracts and test tokens on fresh Anvil chains. Each local manifest records the registry proxy, receiver deployer, factory proxy, test token addresses, simulation payer and gas executor. The gateway reads these files once at startup. The registry supplies the current owner and destination wallets.

In local mode, [devnets.json](../resources/devnets.json) maps each network to its manifest under `RILLPAY_STATE_DIR`. For example, Ethereum uses `network.json` and Base uses `base.json`. The `registry` and `factory` fields hold the two proxy addresses. Use `pnpm contracts status --chain ethereum` to see both active implementation addresses.

Use **Treasury → Sweeps → Pending Sweep** to inspect the wallets on a network. The **Settings** tab there applies to every application. Use **Treasury → Networks → Assets** to toggle built-in assets or add and remove custom tokens. Enabling an asset requires permission in the chain’s registry. Disabling acceptance leaves existing balances eligible for sweeps.

To manage the local chains, run the CLI in another terminal while they are running, with `RILLPAY_MODE=local`. Use a network slug or ID from [networks.json](../resources/networks.json). Use `--all` to apply a command to every deployed network. Each chain confirms its transactions independently.

```sh
pnpm contracts status --chain ethereum
pnpm contracts wallets set --file wallets.json --all
pnpm contracts assets sync --chain 1
pnpm contracts pause --chain 1
pnpm contracts resume --chain 1
pnpm contracts upgrade registry --chain 1
pnpm contracts upgrade factory --chain 1
```

The wallet file contains 1 to 32 distinct addresses. Use treasury accounts only. A receiver without deployed code looks like an ordinary account on chain. This example uses two Anvil test accounts, whose keys are public. Never use them on a real network. In live mode the CLI also refuses wallets with an EIP-7702 delegation, because the delegate's code can forward the funds. Append `--allow-delegated` if you trust it.

```json
{
  "wallets": [
    "0x70997970C51812dc3A010C7d01b50e0d17dc79C8",
    "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC"
  ]
}
```

`assets sync` allows the native currency and the preset tokens in live mode, or the test tokens in local mode. Use `assets allow <address>` for a custom token before enabling it in the dashboard. `assets deny <address>` blocks on-chain sweeps of that asset. Transfer registry ownership with `transfer-ownership <address>` followed by `accept-ownership` from the pending owner.

In local mode the CLI uses unlocked Anvil accounts. For a single network, append `--export-safe` to print a Safe Transaction Builder JSON batch without broadcasting. For an upgrade export, supply the deployed implementation address, for example `pnpm contracts upgrade registry "$IMPLEMENTATION" --chain 1 --export-safe`. Direct upgrades without an address deploy the selected artifact from `pnpm --dir contracts build`. Both commands call `upgradeToAndCall` with empty initialization data. Check the storage layout and the expected implementation for each network. Ownership transfer hands over both upgrade permissions.

## Roles

| Role     | Access                                               |
| -------- | ---------------------------------------------------- |
| Owner    | All applications and dashboard settings              |
| Operator | View one application, create and close orders, sweep |
| Viewer   | View one application                                 |

Owners invite operators and viewers from the dashboard. An invitation is valid for 24 hours. Every account can change its password and add a passkey and an authenticator app under **Security**, beside the sign-out button. Changing the password ends all other sessions of that account. It requires the current password, and a code if an authenticator app is set up.

## Confirmations

Set the policy for each network under **Treasury → Networks → Settings**. New installations use the [built-in policies](../resources/networks.json). Upgrades keep saved policies. To adopt the current default for a network, choose **Reset** and then **Save**. Changes also apply to transfers that are still waiting.

The inclusion block counts as the first confirmation. Base, OP Mainnet and Arbitrum One default to one confirmation, so a qualifying transfer can be credited as soon as the scanner verifies it in an L2 block. This relies on the sequencer and can precede settlement on Ethereum. For irreversible payouts, choose `finalized` and use RPC providers that support the tag.

Avalanche C-Chain, Berachain, BNB Smart Chain, Cronos, Gnosis, Monad, opBNB, Plasma, Polygon, Sei and Sonic default to `finalized`. In tagged modes the scanner waits for the network's `safe` or `finalized` block. The suggested count only applies when switching to fixed confirmations. If the tag is unavailable, settlement waits for a working provider.

## Network status

Choose a status under **Treasury → Networks**. The list switch turns payments on or pauses them.

- **Enabled** accepts new payments on enabled assets.
- **Payments Paused** removes the network from new checkout options. RillPay continues monitoring issued addresses, crediting payments and sweeping balances.
- **Disabled** stops scanning, endpoint checks, gas monitoring and sweeps. Use this for unused networks. Transfers to existing addresses wait until you restart the network.

A new live import starts disabled. On first activation, the scanner saves a starting point at the current confirmed block before opening payments. Earlier blocks are skipped. Subsequent activations resume from the saved cursor and catch up on missed blocks. Upgrades preserve the previous behavior of paused networks.

The scan interval and the name shown in the dashboard are under **Settings** on the same page. Customers always see the standard name.

## Exchange Rates

The default [currency-api feed](https://github.com/fawazahmed0/exchange-api) publishes daily rates. Prices for volatile assets can move between updates. For more frequent quotes, set `RATE_API_URL` to a compatible feed. For example, `vnd.json` should contain a `vnd` object with the number of units of each asset per Vietnamese đồng.

Under **Treasury → Exchange Rates**, you can fix the rate of one pair and leave the others automatic. Set a fixed rate before enabling assets missing from the feed, such as XDAI. Payments keep the rate they were quoted. Deposits use the new rate from the next confirmed transfer.

## Fee Wallets

Sweeps pay gas from one wallet per network. RillPay estimates how many sweeps each balance can cover and warns below 20. You can change the warning levels under **Treasury → Sweeps**.

## Webhooks

A failed webhook is retried up to 12 times over about 17 hours. To see deliveries or send one again, open the menu of an order or deposit account and choose **Webhook Deliveries**. Each transfer sends its own webhook, so a deposit account can have many. To find the webhook of one transfer, use the button beside it under **Payments**. The dashboard shows an alert when webhooks used up their attempts. If you change the webhook address, unfinished deliveries to the old address are paused.

## Monitoring

Prometheus metrics are at `/metrics` on the API port. They have no sign-in, so keep them private.

Watch the log for `Chain scan delayed`. `RPC_DISAGREEMENT` means that two endpoints gave different answers. No payment on that network is credited until they agree. `CHAIN_REORG` means that a settled block was replaced. Scanning on that network stops, and you must check the affected payments by hand.
