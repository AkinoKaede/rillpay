// Deploy the contracts to a real network, at the same addresses on each one.
import { existsSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  concatHex,
  encodeDeployData,
  getContractAddress,
  zeroAddress,
  zeroHash,
} from "viem";
import {
  address,
  artifact,
  connect,
  isDelegated,
  keyAccount,
  proxyImplementation,
  read,
  signer,
  state,
} from "./network.mjs";

// https://github.com/Arachnid/deterministic-deployment-proxy
const create2 = "0x4e59b44847b379578588920cA78FbF26c0B4956C";

function save(path, value) {
  writeFileSync(path + ".tmp", JSON.stringify(value, null, 2) + "\n");
  renameSync(path + ".tmp", path);
}

function plan(owner) {
  const steps = [];
  const add = (name, ...args) => {
    const { abi, evm } = artifact(name);
    const bytecode = "0x" + evm.bytecode.object;
    const data = encodeDeployData({ abi, bytecode, args });
    const target = getContractAddress({
      opcode: "CREATE2",
      from: create2,
      salt: zeroHash,
      bytecode: data,
    });
    steps.push({ name, address: target, data });
    return target;
  };
  const registryLogic = add("WalletRegistry");
  const registry = add("RegistryProxy", registryLogic, owner);
  const deployer = add("ReceiverDeployer", registry);
  const logic = add("PaymentFactory");
  const factory = add("RillProxy", logic, deployer);
  return { owner, registry, deployer, factory, steps };
}

// The first CREATE in ReceiverDeployer constructs the shared clone implementation.
export function receiverAddress(deployer, salt) {
  const implementation = getContractAddress({ from: deployer, nonce: 1n });
  return getContractAddress({
    opcode: "CREATE2",
    from: deployer,
    salt,
    bytecode: concatHex([
      "0x3d602d80600a3d3981f3363d3d373d3d3d363d73",
      implementation,
      "0x5af43d82803e903d91602b57fd5bf3",
    ]),
  });
}

export async function deploy(network, options) {
  const owner = address(options.owner, "owner");
  const keyFile = join(state, "executor.key");
  if (!options.executor && !existsSync(keyFile))
    throw Error("Give --executor, or create " + keyFile);
  const executor = options.executor
    ? address(options.executor, "executor")
    : keyAccount(keyFile).address;
  if (owner === zeroAddress || executor === zeroAddress)
    throw Error("The owner and executor cannot be the zero address");
  if (owner === executor)
    throw Error("The executor key is online, so it must not be the owner");

  // Addresses depend on the exact bytecode. Reuse the first deployment's, so a
  // network added after a compiler or contract change still gets the same ones.
  const journal = join(state, "deployment.rillpay");
  const previous = existsSync(journal) ? read(journal) : undefined;
  const contracts = previous ? previous.plan : plan(owner);
  const chains = previous ? previous.chains : {};
  if (
    previous &&
    (previous.version !== 1 ||
      address(previous.executor, "executor") !== executor)
  )
    throw Error("Incompatible deployment or executor");
  if (address(contracts.owner, "owner") !== owner)
    throw Error("Existing networks were deployed for " + contracts.owner);
  const { registry, deployer, factory, steps } = contracts;
  if (
    !steps.some(
      (step) => step.name === "RegistryProxy" && step.address === registry,
    )
  )
    throw Error("Deployment plan requires a registry proxy");

  const account = signer("RILLPAY_DEPLOYER_KEY_FILE");
  const client = await connect(network, account);
  const code = (target) => client.getCode({ address: target });
  if (!(await code(create2)))
    throw Error("The CREATE2 factory is missing on " + network.name);
  // A Safe has one address per network, and it must exist on this one: nobody
  // could configure or upgrade the contracts otherwise.
  const query = (target, name, functionName, args = []) =>
    client.readContract({
      address: target,
      abi: artifact(name).abi,
      functionName,
      args,
    });
  const currentOwner = (await code(registry))
    ? await query(registry, "WalletRegistry", "owner")
    : owner;
  if (currentOwner === zeroAddress || currentOwner === executor)
    throw Error("Invalid registry owner");
  const ownerCode = await code(currentOwner);
  if (isDelegated(ownerCode ?? "0x")) throw Error("Delegated owner");
  if (!ownerCode && !options.eoaOwner)
    throw Error(
      "The owner is not a contract on " +
        network.name +
        ". Create the Safe there first, or pass --eoa-owner if it is a plain wallet",
    );

  const existing = chains[network.id];
  if (existing && address(existing.executor, "executor") !== executor)
    throw Error("Existing deployment uses executor " + existing.executor);
  const start_block =
    existing?.start_block ?? Math.max(1, Number(await client.getBlockNumber()));
  chains[network.id] ??= {
    chain_id: network.id,
    registry,
    deployer,
    factory,
    executor,
    start_block,
    transactions: {},
  };
  save(journal, { version: 1, plan: contracts, executor, chains });

  const transactions = [];
  for (const step of steps) {
    if (await code(step.address)) continue;
    const hash = await client.sendTransaction({
      to: create2,
      data: concatHex([zeroHash, step.data]),
    });
    chains[network.id].transactions[step.name] = hash;
    save(journal, { version: 1, plan: contracts, executor, chains });
    const { status } = await client.waitForTransactionReceipt({
      hash,
      timeout: 600_000,
    });
    if (status !== "success" || !(await code(step.address)))
      throw Error(step.name + " was not deployed by " + hash);
    transactions.push(hash);
  }

  const registryLogic = await proxyImplementation(client, registry);
  const factoryLogic = await proxyImplementation(client, factory);
  const checks = await Promise.all([
    query(deployer, "ReceiverDeployer", "registry"),
    query(factory, "PaymentFactory", "deployer"),
    query(deployer, "ReceiverDeployer", "predict", [zeroHash]),
  ]);
  const expected = [registry, deployer, receiverAddress(deployer, zeroHash)];
  if (
    checks.some(
      (value, index) => value !== address(expected[index], "contract"),
    )
  )
    throw Error("Deployment check failed on " + network.name);

  return {
    network: network.id,
    ...chains[network.id],
    owner: currentOwner,
    registry_implementation: registryLogic,
    factory_implementation: factoryLogic,
    transactions,
  };
}
