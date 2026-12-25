import type { NetworkStatus } from "../network-status";

export type Node = {
  id: number;
  chain: number;
  url: string;
  provider: string;
  source: string;
  purpose: string;
  enabled: boolean;
  pinned: boolean;
  weight: number;
  requested: boolean;
  keyed: boolean;
  health: string;
  latency: number | null;
  height: number | null;
  capabilities: string[];
  checked: string | null;
  last_ok: string | null;
  failures: number;
  retry_at: string | null;
  error: string | null;
};
export type Inventory = {
  nodes: Node[];
  networks: {
    chain: number;
    monitoring: boolean;
    mode: "confirmations" | "safe" | "finalized";
    depth: number;
    default_confirmations: number;
    discovered_at: string | null;
  }[];
  local: NetworkStatus[];
};
export type Network = Inventory["networks"][number];
export type Payload = Record<string, unknown>;

export function health(n: Node, monitoring = false) {
  if (!n.enabled) return "disabled";
  if (n.requested) return "testing";
  if (n.health === "unknown") return monitoring ? "testing" : "untested";
  return n.health;
}
export const protocol = (n: Node) =>
  n.url.startsWith("wss:") ? "WSS" : "HTTPS";
export const title = (v: string) => v[0].toUpperCase() + v.slice(1);
export function latency(value: number | null) {
  return value == null ? "—" : value + " ms";
}
export const modeLabels = {
  confirmations: "Confirmations",
  safe: "Safe Block",
  finalized: "Finalized Block",
};
