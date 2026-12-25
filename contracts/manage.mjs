import { existsSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { encodeFunctionData, formatEther, getAddress, zeroAddress } from "viem";
import {
  artifact,
  connect,
  isDelegated,
  live,
  proxyImplementation,
  read,
  resource,
  signer,
  state,
  targets,
} from "./network.mjs";

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    chain: { type: "string" },
    all: { type: "boolean" },
    file: { type: "string" },
    tokens: { type: "string" },
    owner: { type: "string" },
    executor: { type: "string" },
    "eoa-owner": { type: "boolean" },
    "allow-delegated": { type: "boolean" },
    "export-safe": { type: "boolean" },
    help: { type: "boolean" },
  },
});

const usage = `pnpm contracts <command> --chain <id or slug>
  deploy --owner <address> [--executor <address>] [--eoa-owner]
  status
  wallets set --file wallets.json [--allow-delegated]
  assets sync [--tokens USDC,USDT,USDT0,USDS,DAI]
  assets allow|deny <address>
  pause | resume
  transfer-ownership <address> | accept-ownership
  upgrade registry|factory [implementation]

Set RILLPAY_STATE_DIR to the directory containing deployment.rillpay.
For live networks set RILLPAY_RPC_<chain ID> to space-separated RPC URLs.
  RILLPAY_DEPLOYER_KEY_FILE  key that pays for deploy
  RILLPAY_OWNER_KEY_FILE     key of the registry owner, for every change
Use --all for every configured network. Use --export-safe with one network to
print a Safe Transaction Builder batch instead of signing with an owner key.

Set RILLPAY_MODE=local to manage the Anvil networks. There, deploy takes only
--all.`;

const exportSafe = values["export-safe"];
const [command, action, argument] = positionals;
function walletList() {
  const { wallets } = read(values.file);
  if (!Array.isArray(wallets) || wallets.length < 1 || wallets.length > 32)
    throw Error("Expected 1 to 32 wallets");
  const addresses = wallets.map((wallet) => getAddress(wallet));
  if (
    addresses.includes(zeroAddress) ||
    new Set(addresses).size !== addresses.length
  )
    throw Error("Expected distinct nonzero wallet addresses");
  return addresses;
}

// Stolen and published keys are often delegated to code that forwards every
// deposit to a thief, so a delegated destination needs a deliberate choice.
async function destinations(client, network, query, deployment) {
  const wallets = walletList();
  const reserved = [
    deployment.registry,
    deployment.deployer,
    deployment.factory,
  ].map((address) => getAddress(address));
  for (const wallet of wallets) {
    if (reserved.includes(wallet) || !(await query("validDestination", wallet)))
      throw Error("Invalid treasury destination " + wallet);
    if (
      live &&
      !values["allow-delegated"] &&
      isDelegated(await client.getCode({ address: wallet }))
    )
      throw Error(
        wallet +
          " has an EIP-7702 delegation on " +
          network.name +
          ", so other code can move its funds. If you set that up yourself, pass --allow-delegated",
      );
  }
  return wallets;
}

// The gateway credits deposits with these decimals, so a wrong entry would
// misprice every payment in that token.
async function presets(client, network, deployment) {
  const { assets } = resource("asset-seeds");
  const abi = artifact("TestToken").abi;
  const tokens = [];
  const selected = values.tokens?.toUpperCase().split(",");
  for (const symbol of selected ?? []) {
    if (!assets.some((asset) => asset.symbol.toUpperCase() === symbol))
      throw Error("Unknown preset " + symbol);
  }
  for (const { chain_id, contract, decimals, symbol } of assets) {
    if (
      chain_id !== network.id ||
      (selected && !selected.includes(symbol.toUpperCase()))
    )
      continue;
    if (!contract) {
      tokens.push(zeroAddress);
      continue;
    }
    const address = getAddress(live ? contract : deployment.tokens[symbol]);
    const actual = await client.readContract({
      address,
      abi,
      functionName: "decimals",
    });
    if (actual !== decimals)
      throw Error(symbol + " has unexpected decimals: " + actual);
    tokens.push(address);
  }
  if (!tokens.length) throw Error("No matching presets on " + network.id);
  return tokens;
}

function deploymentFor(network) {
  if (live) return read(join(state, "deployment.rillpay")).chains[network.id];
  const path = join(state, network.manifest);
  return existsSync(path) ? read(path) : undefined;
}

async function manage(network, deployment) {
  const registryABI = artifact("WalletRegistry").abi;
  const factory = artifact("PaymentFactory");
  const registry = getAddress(deployment.registry);
  const factoryProxy = getAddress(deployment.factory);
  if (deployment.chain_id !== network.evmId)
    throw Error("The manifest is for another chain");
  const client = await connect(network);

  const query = (functionName, ...args) =>
    client.readContract({
      address: registry,
      abi: registryABI,
      functionName,
      args,
    });
  const owner = await query(
    command === "accept-ownership" ? "pendingOwner" : "owner",
  );
  if (owner === zeroAddress) throw Error("Missing signer");
  if (owner === getAddress(deployment.executor))
    throw Error("The online executor cannot manage the registry");
  // Anvil accounts are unlocked in the node, so an address is enough there.
  let account = owner;
  if (live && !exportSafe && command !== "status") {
    account = signer("RILLPAY_OWNER_KEY_FILE");
    if (account.address !== owner)
      throw Error("The registry signer is " + owner + ". Use --export-safe");
  }
  const receipt = async (hash) => {
    const result = await client.waitForTransactionReceipt({
      hash,
      confirmations: 1,
    });
    if (result.status !== "success")
      throw Error("Transaction reverted " + hash);
    return result;
  };

  if (command === "status") {
    return {
      network: network.id,
      registry,
      factory: factoryProxy,
      registry_implementation: await proxyImplementation(client, registry),
      factory_implementation: await proxyImplementation(client, factoryProxy),
      owner,
      pendingOwner: await query("pendingOwner"),
      paused: await query("paused"),
      wallets: await query("wallets"),
      executor: deployment.executor,
      executorBalance: formatEther(
        await client.getBalance({ address: deployment.executor }),
      ),
    };
  }

  const transactions = [];
  async function change(functionName, ...args) {
    const upgradeFactory = command === "upgrade" && action === "factory";
    const address = upgradeFactory ? factoryProxy : registry;
    const abi = upgradeFactory ? factory.abi : registryABI;
    const call = { address, abi, functionName, args, account };
    const { request } = await client.simulateContract(call);
    if (exportSafe) {
      transactions.push({
        to: address,
        value: "0",
        data: encodeFunctionData(call),
        contractMethod: null,
        contractInputsValues: null,
      });
    } else {
      const hash = await client.writeContract(request);
      await receipt(hash);
      transactions.push(hash);
    }
  }

  switch (command) {
    case "wallets":
      if (action !== "set" || !values.file) throw Error(usage);
      await change(
        "setWallets",
        await destinations(client, network, query, deployment),
      );
      break;
    case "assets":
      if (action === "sync") {
        const tokens = await presets(client, network, deployment);
        for (const token of tokens) {
          if (!(await query("allowedAssets", token)))
            await change("setAsset", token, true);
        }
      } else if (action === "allow" || action === "deny") {
        await change("setAsset", getAddress(argument), action === "allow");
      } else throw Error(usage);
      break;
    case "pause":
    case "resume":
      await change("setPaused", command === "pause");
      break;
    case "transfer-ownership":
      if (getAddress(action) === getAddress(deployment.executor))
        throw Error("The online executor cannot own the registry");
      await change("transferOwnership", getAddress(action));
      break;
    case "accept-ownership":
      await change("acceptOwnership");
      break;
    case "upgrade": {
      if (!["registry", "factory"].includes(action) || positionals.length > 3)
        throw Error(usage);
      const target = action === "registry" ? registry : factoryProxy;
      const logic =
        action === "registry" ? artifact("WalletRegistry") : factory;
      let implementation = argument;
      if (!implementation) {
        if (exportSafe)
          throw Error("Provide the deployed implementation address");
        const hash = await client.deployContract({
          account,
          abi: logic.abi,
          bytecode: "0x" + logic.evm.bytecode.object,
        });
        implementation = (await receipt(hash)).contractAddress;
      }
      const next = getAddress(implementation);
      await change("upgradeToAndCall", next, "0x");
      if (!exportSafe && (await proxyImplementation(client, target)) !== next)
        throw Error("Unexpected implementation after " + action + " upgrade");
      break;
    }
    default:
      throw Error(usage);
  }
  if (exportSafe)
    return {
      version: "1.0",
      chainId: String(network.evmId),
      createdAt: Date.now(),
      meta: { name: "RillPay " + command, createdFromSafeAddress: owner },
      transactions,
    };
  return { network: network.id, transactions };
}

async function main() {
  if (values.help || !command) return console.log(usage);
  const all = values.all || (command === "status" && !values.chain);
  if ((all && values.chain) || (exportSafe && (all || command === "status")))
    throw Error(usage);
  if (
    values.tokens !== undefined &&
    (command !== "assets" || action !== "sync")
  )
    throw Error(usage);
  const deploying = command === "deploy";
  if (deploying && (action || values.file || exportSafe)) throw Error(usage);
  if (deploying && !live) {
    if (!all) throw Error(usage);
    await import("./devnet.mjs");
    return;
  }
  let networks = targets(all ? undefined : values.chain);
  if (!networks.length) throw Error(usage);
  if (deploying) {
    if (!values.owner) throw Error(usage);
    const { deploy } = await import("./deploy.mjs");
    for (const network of networks) {
      const result = await deploy(network, {
        owner: values.owner,
        executor: values.executor,
        eoaOwner: values["eoa-owner"],
      });
      console.log(JSON.stringify(result, null, 2));
    }
    return;
  }
  if (all) networks = networks.filter((n) => deploymentFor(n));
  if (!networks.length) throw Error("No deployments in " + state);
  for (const network of networks) {
    const deployment = deploymentFor(network);
    if (!deployment) throw Error("No deployment on " + network.id);
    console.log(JSON.stringify(await manage(network, deployment), null, 2));
  }
}

main().catch((error) => {
  console.error(error.shortMessage ?? error.message);
  process.exitCode = 1;
});
