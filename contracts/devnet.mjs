import fs from "node:fs";
import { fileURLToPath } from "node:url";
import { devnets as networks } from "../scripts/local-ports.ts";
import {
  createTestClient,
  erc20Abi,
  http,
  publicActions,
  walletActions,
  zeroHash,
} from "viem";
import { foundry } from "viem/chains";

const read = (path) => JSON.parse(fs.readFileSync(path, "utf8"));
const { assets } = read(
  new URL("../resources/asset-seeds.json", import.meta.url),
);
const dir =
  process.env.RILLPAY_STATE_DIR ||
  fileURLToPath(new URL("../.local/devnet", import.meta.url));
const artifact = (name) =>
  read(new URL("./out/" + name + ".json", import.meta.url));
fs.mkdirSync(dir, { recursive: true, mode: 0o700 });

async function prepare(network, reference) {
  const client = createTestClient({
    mode: "anvil",
    chain: foundry,
    transport: http("http://127.0.0.1:" + network.port),
  })
    .extend(publicActions)
    .extend(walletActions);
  if ((await client.getChainId()) !== foundry.id)
    throw Error("Local Anvil required");
  const [account, first, second, executor, payer] = await client.getAddresses();
  const path = dir + "/" + network.manifest;
  const receipt = async (hash) => {
    const result = await client.waitForTransactionReceipt({ hash: await hash });
    if (result.status !== "success") throw Error("Deployment failed");
    return result.contractAddress;
  };
  function deploy(name, ...args) {
    const { abi, evm } = artifact(name);
    return receipt(
      client.deployContract({
        account,
        abi,
        bytecode: "0x" + evm.bytecode.object,
        args,
      }),
    );
  }
  const configure = (address, functionName, ...args) =>
    receipt(
      client.writeContract({
        account,
        address,
        abi: artifact("WalletRegistry").abi,
        functionName,
        args,
      }),
    );
  let deployment;
  if (fs.existsSync(path)) {
    deployment = read(path);
    if (!(await client.getCode({ address: deployment.factory })))
      throw Error(
        "Anvil state missing. Restore the matching .local/devnet directory.",
      );
    await client.readContract({
      address: deployment.registry,
      abi: artifact("WalletRegistry").abi,
      functionName: "upgradeKind",
    });
  } else {
    if ((await client.getTransactionCount({ address: account })) !== 0)
      throw Error("Existing local chain is missing " + network.manifest);
    const registryLogic = await deploy("WalletRegistry");
    const registry = await deploy("RegistryProxy", registryLogic, account);
    const deployer = await deploy("ReceiverDeployer", registry);
    const logic = await deploy("PaymentFactory");
    const factory = await deploy("RillProxy", logic, deployer);
    await configure(registry, "setWallets", [first, second]);
    deployment = {
      registry,
      deployer,
      factory,
      executor,
      payer,
      tokens: {},
      chain_id: foundry.id,
    };
  }
  const { registry, deployer, tokens } = deployment;
  const predicted = await client.readContract({
    address: deployer,
    abi: artifact("ReceiverDeployer").abi,
    functionName: "predict",
    args: [zeroHash],
  });
  if (reference && predicted !== reference.predicted)
    throw Error("Receiver address mismatch on " + network.id);

  for (const asset of assets.filter(
    (a) => a.chain_id === network.id && a.kind === "erc20",
  )) {
    const { symbol, decimals } = asset;
    if (!tokens[symbol]) {
      tokens[symbol] = await deploy("TestToken", symbol, decimals);
      await configure(registry, "setAsset", tokens[symbol], true);
      await receipt(
        client.writeContract({
          account,
          address: tokens[symbol],
          abi: artifact("TestToken").abi,
          functionName: "transfer",
          args: [payer, 500_000n * 10n ** BigInt(decimals)],
        }),
      );
    }
    const token = { address: tokens[symbol], abi: erc20Abi };
    if (
      (await client.readContract({ ...token, functionName: "decimals" })) !==
        decimals ||
      (await client.readContract({ ...token, functionName: "symbol" })) !==
        symbol
    )
      throw Error("Local token mismatch: " + network.id + "-" + symbol);
  }
  fs.writeFileSync(path + ".tmp", JSON.stringify(deployment, null, 2));
  fs.renameSync(path + ".tmp", path);
  return { predicted };
}

const reference = await prepare(networks[0]);
for (const network of networks.slice(1)) await prepare(network, reference);
