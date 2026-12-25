// Which chains the tools talk to, and with which keys.
import { readFileSync, statSync } from "node:fs";
import { devnets } from "../scripts/local-ports.ts";
import {
  createWalletClient,
  defineChain,
  fallback,
  getAddress,
  http,
  publicActions,
} from "viem";
import { privateKeyToAccount } from "viem/accounts";
import { foundry } from "viem/chains";

const implementationSlot =
  "0x360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc";

export async function proxyImplementation(client, address) {
  const slot = await client.getStorageAt({ address, slot: implementationSlot });
  if (!slot || BigInt(slot) === 0n)
    throw Error("Missing proxy implementation at " + address);
  return getAddress("0x" + slot.slice(-40));
}

export const read = (path) => JSON.parse(readFileSync(path, "utf8"));
export const resource = (name) =>
  read(new URL("../resources/" + name + ".json", import.meta.url));
export const artifact = (name) =>
  read(new URL("./out/" + name + ".json", import.meta.url));

// The same default as the gateway: real networks unless local is asked for.
const mode = process.env.RILLPAY_MODE || "live";
function refuse(message) {
  console.error(message);
  process.exit(1);
}
if (mode !== "live" && mode !== "local")
  refuse("RILLPAY_MODE must be live or local");
export const live = mode === "live";
export const state =
  process.env.RILLPAY_STATE_DIR || (live ? undefined : ".local/devnet");
if (!state)
  refuse(
    "RILLPAY_STATE_DIR is required. For test networks, set RILLPAY_MODE=local",
  );

function privateFile(path) {
  if (statSync(path).mode & 0o077)
    throw Error(path + " must not be accessible to other users (chmod 600)");
  return readFileSync(path, "utf8");
}

export function keyAccount(path) {
  const key = privateFile(path).trim().replace(/^0x/, "");
  if (!/^[0-9a-fA-F]{64}$/.test(key))
    throw Error(path + " must hold one hex private key");
  return privateKeyToAccount("0x" + key);
}

export function signer(variable) {
  const path = process.env[variable];
  if (!path) throw Error("Set " + variable + " to a private key file");
  return keyAccount(path);
}

/** Networks matching an ID or slug, or every configured one. */
export function targets(selected) {
  const matches = (n) =>
    selected === undefined ||
    String(n.chain_id) === selected ||
    n.slug === selected;
  const catalog = resource("networks").filter(matches);
  if (!live) {
    return devnets
      .filter((net) => catalog.some((n) => n.chain_id === net.id))
      .map(({ id, port, manifest }) => ({
        id,
        evmId: foundry.id,
        manifest,
        urls: ["http://127.0.0.1:" + port],
      }));
  }
  return catalog
    .filter((n) => process.env["RILLPAY_RPC_" + n.chain_id])
    .map((n) => ({
      id: n.chain_id,
      evmId: n.chain_id,
      name: n.name,
      native: n.native,
      urls: process.env["RILLPAY_RPC_" + n.chain_id]
        .split(/\s+/)
        .filter((url) => /^https?:/.test(url)),
    }));
}

/** Connect only to endpoints that serve the expected chain. */
export async function connect(network, account) {
  const { evmId, urls } = network;
  if (!urls.length) throw Error("Missing HTTPS endpoint for " + network.name);
  const chain = live
    ? defineChain({
        id: evmId,
        name: network.name,
        nativeCurrency: {
          name: network.native,
          symbol: network.native,
          decimals: 18,
        },
        rpcUrls: { default: { http: urls } },
      })
    : foundry;
  for (const url of urls) {
    const client = createWalletClient({ chain, transport: http(url) });
    if ((await client.getChainId()) !== evmId)
      throw Error(
        live ? "An endpoint serves another chain" : "Local Anvil required",
      );
  }
  return createWalletClient({
    account,
    chain,
    transport: fallback(urls.map((url) => http(url))),
  }).extend(publicActions);
}

export const address = (value, name) => {
  try {
    return getAddress(value);
  } catch {
    throw Error("Invalid " + name + " address");
  }
};

// An EIP-7702 wallet runs another contract's code. It is still controlled by one
// key, and that code can move whatever the wallet receives.
export const isDelegated = (code) =>
  code?.toLowerCase().startsWith("0xef0100") ?? false;
