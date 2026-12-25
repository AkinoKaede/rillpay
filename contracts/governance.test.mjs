import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import test from "node:test";
import { receiverAddress } from "./deploy.mjs";
import { proxyImplementation, targets } from "./network.mjs";
import {
  createTestClient,
  encodeAbiParameters,
  encodeFunctionData,
  getAddress,
  getContract,
  http,
  keccak256,
  parseEventLogs,
  publicActions,
  stringToHex,
  walletActions,
  zeroAddress,
  zeroHash,
} from "viem";
import { foundry } from "viem/chains";

async function setup(t) {
  assert.equal(process.env.RILLPAY_TEST_INSTANCE, "1");
  assert.equal(process.env.RILLPAY_MODE, "local");
  const client = createTestClient({
    chain: foundry,
    mode: "anvil",
    transport: http(targets("ethereum")[0].urls[0]),
  })
    .extend(publicActions)
    .extend(walletActions);
  assert.equal(await client.getChainId(), foundry.id);
  const snapshot = await client.snapshot();
  t.after(() => client.revert({ id: snapshot }));
  const network = JSON.parse(
    readFileSync(process.env.RILLPAY_STATE_DIR + "/network.json"),
  );
  const [owner, next, other] = await client.getAddresses();
  const artifact = (name) => JSON.parse(readFileSync("out/" + name + ".json"));
  const contract = (name, address) =>
    getContract({ client, address, abi: artifact(name).abi });
  const registry = contract("WalletRegistry", network.registry);
  const factory = contract("PaymentFactory", network.factory);
  const deployer = contract("ReceiverDeployer", network.deployer);
  const mine = async (hash) => {
    const receipt = await client.waitForTransactionReceipt({
      hash: await hash,
    });
    assert.equal(receipt.status, "success");
    return receipt;
  };
  return {
    client,
    network,
    owner,
    next,
    other,
    artifact,
    contract,
    registry,
    factory,
    deployer,
    mine,
  };
}

test("Registry handover also transfers Factory upgrade authority", async (t) => {
  const {
    client,
    network,
    owner,
    next,
    other,
    artifact,
    registry,
    factory,
    deployer,
    mine,
  } = await setup(t);
  const logic = artifact("PaymentFactory");
  const { contractAddress } = await mine(
    client.deployContract({
      account: owner,
      abi: logic.abi,
      bytecode: "0x" + logic.evm.bytecode.object,
    }),
  );
  const upgrade = (account) =>
    factory.simulate.upgradeToAndCall([contractAddress, "0x"], { account });
  const receiver = await deployer.read.predict([zeroHash]);
  assert.equal(await registry.read.allowedAssets([zeroAddress]), true);
  await assert.rejects(
    deployer.simulate.sweep([zeroHash, other], { account: other }),
    /Unavailable/,
  );
  await assert.rejects(
    registry.simulate.renounceOwnership({ account: owner }),
    /RenunciationDisabled/,
  );
  await mine(registry.write.transferOwnership([other], { account: owner }));
  await mine(
    registry.write.transferOwnership([zeroAddress], { account: owner }),
  );
  assert.equal(await registry.read.pendingOwner(), zeroAddress);
  await mine(registry.write.transferOwnership([next], { account: owner }));
  assert.equal(await registry.read.owner(), owner);
  assert.equal(await registry.read.pendingOwner(), next);
  await assert.rejects(
    registry.simulate.acceptOwnership({ account: other }),
    /OwnableUnauthorizedAccount/,
  );
  await assert.rejects(upgrade(next), /Owner only/);
  await upgrade(owner);
  await mine(registry.write.acceptOwnership({ account: next }));
  assert.equal(await registry.read.owner(), next);
  assert.equal(await registry.read.pendingOwner(), zeroAddress);
  await assert.rejects(upgrade(owner), /Owner only/);
  await assert.rejects(
    registry.simulate.setPaused([true], { account: owner }),
    /OwnableUnauthorizedAccount/,
  );
  await mine(registry.write.setPaused([true], { account: next }));
  await assert.rejects(
    registry.read.resolve([receiver, zeroAddress]),
    /EnforcedPause/,
  );
  await mine(registry.write.setPaused([false], { account: next }));
  await registry.read.resolve([receiver, zeroAddress]);
  const { request } = await upgrade(next);
  await mine(client.writeContract(request));
  assert.equal(
    (await factory.read.deployer()).toLowerCase(),
    network.deployer.toLowerCase(),
  );
  assert.equal(await deployer.read.predict([zeroHash]), receiver);
});

test("Compact sweep preserves routing, skips empty receivers and costs less than Factory", async (t) => {
  const {
    client,
    network,
    owner,
    other,
    contract,
    registry,
    factory,
    deployer,
    mine,
  } = await setup(t);
  const asset = getAddress(network.tokens.USDC);
  const token = contract("TestToken", asset);
  const salts = [zeroHash, keccak256(stringToHex("second"))];
  const empty = keccak256(stringToHex("empty"));
  const predict = (salt) => deployer.read.predict([salt]);
  const receivers = await Promise.all(salts.map(predict));
  for (const receiver of receivers) {
    await mine(token.write.transfer([receiver, 100n], { account: owner }));
  }
  const args = [asset, salts];
  const caller = { account: other };
  await mine(registry.write.setPaused([true], { account: owner }));
  assert.equal(await registry.read.available([asset]), false);
  assert.deepEqual(await registry.read.availability([[asset, zeroAddress]]), [
    false,
    false,
  ]);
  await assert.rejects(
    client.simulateContract({
      ...caller,
      address: deployer.address,
      abi: [
        ...deployer.abi,
        ...registry.abi.filter((item) => item.type === "error"),
      ],
      functionName: "sweepAsset",
      args,
    }),
    /EnforcedPause/,
  );
  await mine(registry.write.setPaused([false], { account: owner }));
  await mine(registry.write.setAsset([asset, false], { account: owner }));
  assert.deepEqual(await registry.read.availability([[asset, zeroAddress]]), [
    false,
    true,
  ]);
  await assert.rejects(
    deployer.simulate.sweepAsset(args, caller),
    /Unavailable/,
  );
  await mine(registry.write.setAsset([asset, true], { account: owner }));

  const id = await client.snapshot();
  const requests = salts.map((salt) => ({ salt, asset }));
  const batch = await mine(factory.write.batchSweep([requests], caller));
  await client.revert({ id });
  const compact = await mine(deployer.write.sweepAsset(args, caller));
  assert.ok(compact.gasUsed < batch.gasUsed);
  const events = parseEventLogs({
    abi: deployer.abi,
    logs: compact.logs,
    eventName: "Swept",
  });
  assert.equal(events.length, receivers.length);
  for (const [i, receiver] of receivers.entries()) {
    const recipient = await registry.read.resolve([receiver, asset]);
    assert.deepEqual(events[i].args, {
      receiver,
      asset,
      recipient,
      amount: 100n,
    });
    assert.equal(await token.read.balanceOf([receiver]), 0n);
  }
  await mine(token.write.transfer([receivers[0], 5n], { account: owner }));
  const repeat = await mine(
    deployer.write.sweepAsset([asset, [empty, ...salts, zeroHash]], caller),
  );
  assert.equal(
    await client.getCode({ address: await predict(empty) }),
    undefined,
  );
  assert.equal(await token.read.balanceOf([receivers[0]]), 0n);
  assert.equal(
    repeat.logs.filter(
      (log) => log.address.toLowerCase() === deployer.address.toLowerCase(),
    ).length,
    1,
  );
});

test("Wallet changes apply to existing and future receivers without moving their addresses", async (t) => {
  const { owner, next, other, registry, deployer, mine } = await setup(t);
  const before = await deployer.read.predict([zeroHash]);
  await mine(deployer.write.deployReceiver([zeroHash], { account: other }));
  const destinations = [getAddress(next)];
  await assert.rejects(
    registry.simulate.setWallets([destinations], { account: other }),
    /OwnableUnauthorizedAccount/,
  );
  for (const invalid of [
    [],
    [zeroAddress],
    [next, next],
    Array(33).fill(destinations[0]),
  ]) {
    await assert.rejects(
      registry.simulate.setWallets([invalid], { account: owner }),
      /Invalid|Duplicate/,
    );
  }
  await mine(registry.write.setWallets([destinations], { account: owner }));
  assert.deepEqual(await registry.read.wallets(), destinations);
  assert.equal(await registry.read.ready(), true);
  assert.equal(await deployer.read.predict([zeroHash]), before);
  const after = await deployer.read.predict([keccak256(stringToHex("new"))]);
  for (const receiver of [before, after]) {
    assert.equal(await registry.read.resolve([receiver, zeroAddress]), next);
  }
});

test("Management CLI exports Safe changes and upgrades each proxy independently", async (t) => {
  const { registry, next, network } = await setup(t);
  const run = (...args) =>
    JSON.parse(
      execFileSync(
        process.execPath,
        ["manage.mjs", ...args, "--chain", "ethereum"],
        { encoding: "utf8" },
      ),
    );
  const before = run("status");
  run("assets", "deny", network.tokens.USDS);
  run("assets", "deny", network.tokens.WBTC);
  const approvals = run(
    "assets",
    "sync",
    "--tokens",
    "USDC,USDT,USDT0,USDS,DAI",
    "--export-safe",
  );
  assert.equal(approvals.transactions.length, 1);
  assert.equal(approvals.transactions[0].to, getAddress(network.registry));
  run("assets", "sync", "--tokens", "USDC,USDT,USDT0,USDS,DAI");
  assert.equal(await registry.read.allowedAssets([network.tokens.USDS]), true);
  assert.equal(await registry.read.allowedAssets([network.tokens.WBTC]), false);
  const file = process.env.RILLPAY_STATE_DIR + "/wallets.json";
  writeFileSync(file, JSON.stringify({ wallets: [next] }));
  const batch = run("wallets", "set", "--file", file, "--export-safe");
  assert.equal(batch.chainId, String(foundry.id));
  assert.equal(batch.transactions.length, 1);
  assert.equal(batch.transactions[0].to, getAddress(network.registry));
  assert.deepEqual(await registry.read.wallets(), before.wallets);
  run("wallets", "set", "--file", file);
  for (const kind of ["registry", "factory"]) {
    const batch = run(
      "upgrade",
      kind,
      before[kind + "_implementation"],
      "--export-safe",
    );
    assert.equal(batch.transactions[0].to, before[kind]);
  }
  run("upgrade", "registry");
  const middle = run("status");
  assert.notEqual(
    middle.registry_implementation,
    before.registry_implementation,
  );
  assert.equal(middle.factory_implementation, before.factory_implementation);
  run("upgrade", "factory");
  const after = run("status");
  assert.deepEqual(after.wallets, [getAddress(next)]);
  assert.equal(after.registry, before.registry);
  assert.equal(after.factory, before.factory);
  assert.equal(after.registry_implementation, middle.registry_implementation);
  assert.notEqual(after.factory_implementation, before.factory_implementation);
});

test("Ten distinct wallets route by receiver and asset with one full payment", async (t) => {
  const {
    client,
    owner,
    network,
    registry,
    deployer,
    factory,
    mine,
    contract,
  } = await setup(t);
  const wallets = (await client.getAddresses()).map((address) =>
    getAddress(address),
  );
  assert.equal(wallets.length, 10);
  const asset = getAddress(network.tokens.USDC);
  const token = contract("TestToken", asset);
  const salt = keccak256(stringToHex("deployed"));
  const clone = await deployer.read.predict([salt]);
  await mine(deployer.write.deployReceiver([salt], { account: owner }));
  const implementation = await deployer.read.implementation();
  const registryLogic = await proxyImplementation(client, registry.address);
  const factoryLogic = await proxyImplementation(client, factory.address);
  for (const wallet of [
    asset,
    registry.address,
    deployer.address,
    factory.address,
    implementation,
    registryLogic,
    factoryLogic,
    clone,
  ]) {
    assert.equal(await registry.read.validDestination([wallet]), false);
    await assert.rejects(
      registry.simulate.setWallets([[wallet]], { account: owner }),
      /Invalid destination/,
    );
  }
  await mine(registry.write.setWallets([wallets], { account: owner }));
  assert.deepEqual(await registry.read.wallets(), wallets);
  const salts = Array.from({ length: 16 }, (_, i) =>
    keccak256(stringToHex("payment " + i)),
  );
  const receivers = await Promise.all(
    salts.map((s) => deployer.read.predict([s])),
  );
  const targets = receivers.map((receiver) => {
    const hash = keccak256(
      encodeAbiParameters(
        [{ type: "address" }, { type: "address" }],
        [receiver, asset],
      ),
    );
    return wallets[Number(BigInt(hash) % 10n)];
  });
  for (const receiver of receivers)
    await mine(token.write.transfer([receiver, 100n], { account: owner }));
  const receipt = await mine(
    deployer.write.sweepAsset([asset, salts], { account: owner }),
  );
  const events = parseEventLogs({
    abi: deployer.abi,
    logs: receipt.logs,
    eventName: "Swept",
  });
  assert.deepEqual(
    events.map((event) => event.args.recipient),
    targets,
  );
  assert.ok(events.every((event) => event.args.amount === 100n));
  await assert.rejects(
    contract("Receiver", clone).simulate.sweep([asset, 1n], { account: owner }),
    /Deployer only/,
  );
});

test("Fee-on-transfer sweeps revert without a posting or a deployed clone", async (t) => {
  const { client, owner, registry, deployer, artifact, contract, mine } =
    await setup(t);
  const fee = artifact("FeeTestToken");
  const receipt = await mine(
    client.deployContract({
      account: owner,
      abi: fee.abi,
      bytecode: "0x" + fee.evm.bytecode.object,
    }),
  );
  const token = contract("FeeTestToken", receipt.contractAddress);
  const salt = keccak256(stringToHex("fee"));
  const receiver = await deployer.read.predict([salt]);
  await mine(
    registry.write.setAsset([token.address, true], { account: owner }),
  );
  await mine(token.write.transfer([receiver, 100n], { account: owner }));
  await assert.rejects(
    deployer.simulate.sweep([salt, token.address], { account: owner }),
    /Inexact transfer/,
  );
  const hash = await deployer.write.sweep([salt, token.address], {
    account: owner,
    gas: 500000n,
  });
  const failed = await client.waitForTransactionReceipt({ hash });
  assert.equal(failed.status, "reverted");
  assert.equal(failed.logs.length, 0);
  assert.equal(await token.read.balanceOf([receiver]), 99n);
  assert.equal(await client.getCode({ address: receiver }), undefined);
});

test("Mixed batch routes full balances and a deployed receiver accepts a second native payment", async (t) => {
  const {
    client,
    network,
    owner,
    other,
    contract,
    factory,
    deployer,
    registry,
    mine,
  } = await setup(t);
  const asset = getAddress(network.tokens.USDC);
  const token = contract("TestToken", asset);
  const salt = keccak256(stringToHex("mixed"));
  const receiver = await deployer.read.predict([salt]);
  const payment = { account: owner, to: receiver, value: 100n };
  const requests = [asset, zeroAddress].map((asset) => ({ salt, asset }));
  for (let round = 0; round < 2; round++) {
    await mine(token.write.transfer([receiver, 42n], { account: owner }));
    const gas = await client.estimateGas(payment);
    if (round) assert.ok(gas > 21000n);
    await mine(client.sendTransaction({ ...payment, gas }));
    const receipt = await mine(
      factory.write.batchSweep([requests], { account: other }),
    );
    const events = parseEventLogs({
      abi: deployer.abi,
      logs: receipt.logs,
      eventName: "Swept",
    });
    assert.deepEqual(
      events.map((event) => event.args.amount),
      [42n, 100n],
    );
    for (const [i, event] of events.entries()) {
      assert.equal(event.args.asset, requests[i].asset);
      assert.equal(
        event.args.recipient,
        await registry.read.resolve([receiver, requests[i].asset]),
      );
    }
    assert.equal(await client.getBalance({ address: receiver }), 0n);
    assert.equal(await token.read.balanceOf([receiver]), 0n);
  }
});

test("Registry upgrade preserves governance, routing and pre-existing receivers", async (t) => {
  const {
    client,
    network,
    owner,
    next,
    other,
    registry,
    factory,
    deployer,
    artifact,
    contract,
    mine,
  } = await setup(t);
  const registryLogic = await proxyImplementation(client, registry.address);
  const factoryLogic = await proxyImplementation(client, factory.address);
  for (const address of [registry.address, registryLogic]) {
    await assert.rejects(
      contract("WalletRegistry", address).simulate.initialize([other], {
        account: other,
      }),
      /InvalidInitialization/,
    );
  }
  for (const [proxy, wrong] of [
    [registry, factoryLogic],
    [factory, registryLogic],
  ]) {
    await assert.rejects(
      proxy.simulate.upgradeToAndCall([wrong, "0x"], { account: owner }),
      /Wrong implementation kind/,
    );
  }

  const token = contract("TestToken", network.tokens.USDC);
  const salt = keccak256(stringToHex("existing receiver"));
  const receiver = receiverAddress(deployer.address, salt);
  assert.equal(await deployer.read.predict([salt]), receiver);
  assert.equal(await client.getCode({ address: receiver }), undefined);
  await mine(deployer.write.deployReceiver([salt], { account: other }));
  assert.equal(
    await contract("Receiver", receiver).read.registry(),
    getAddress(registry.address),
  );
  await mine(token.write.transfer([receiver, 123n], { account: owner }));
  await mine(registry.write.setWallets([[other]], { account: owner }));
  await mine(registry.write.setPaused([true], { account: owner }));
  await mine(registry.write.transferOwnership([next], { account: owner }));

  const { abi, evm } = artifact("TestRegistryV2");
  const { contractAddress } = await mine(
    client.deployContract({
      account: owner,
      abi,
      bytecode: "0x" + evm.bytecode.object,
    }),
  );
  const call = [
    contractAddress,
    encodeFunctionData({ abi, functionName: "initializeV2" }),
  ];
  await assert.rejects(
    registry.simulate.upgradeToAndCall(call, { account: next }),
    /OwnableUnauthorizedAccount/,
  );
  await mine(registry.write.upgradeToAndCall(call, { account: owner }));
  const upgraded = contract("TestRegistryV2", registry.address);
  assert.equal(await upgraded.read.revision(), 2n);
  assert.equal(await registry.read.owner(), getAddress(owner));
  assert.equal(await registry.read.pendingOwner(), getAddress(next));
  assert.equal(await registry.read.paused(), true);
  assert.deepEqual(await registry.read.wallets(), [getAddress(other)]);
  assert.equal(await registry.read.allowedAssets([token.address]), true);
  assert.equal(await registry.read.allowedAssets([zeroAddress]), true);
  assert.equal(
    await proxyImplementation(client, factory.address),
    factoryLogic,
  );
  await mine(registry.write.acceptOwnership({ account: next }));
  await assert.rejects(
    registry.simulate.upgradeToAndCall([registryLogic, "0x"], {
      account: owner,
    }),
    /OwnableUnauthorizedAccount/,
  );
  await registry.simulate.upgradeToAndCall([registryLogic, "0x"], {
    account: next,
  });
  await mine(registry.write.setPaused([false], { account: next }));
  assert.equal(await deployer.read.predict([salt]), receiver);
  const before = await token.read.balanceOf([other]);
  await mine(deployer.write.sweep([salt, token.address], { account: owner }));
  assert.equal(await token.read.balanceOf([other]), before + 123n);
});
