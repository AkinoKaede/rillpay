import type { NetworkStatus } from "../network-status";

export type Role = "monitor" | "live" | "fallback" | "subscribe";
type ConfirmationMode = "confirmations" | "safe" | "finalized";
export type Node = {
  id: number;
  chain: number;
  url: string;
  provider: string;
  source: string;
  protocol: string;
  deployed: boolean;
  automatic: boolean;
  purpose: string;
  role: Role;
  enabled: boolean;
  pinned: boolean;
  weight: number;
  requested: boolean;
  keyed: boolean;
  /** The address contains a key, and `url` shows a digest in its place. */
  hidden_key: boolean;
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
    accepting: boolean;
    disabled: boolean;
    starting: boolean;
    display_name: string | null;
    poll_interval_ms: number | null;
    default_poll_interval_ms: number;
    monitoring: boolean;
    mode: ConfirmationMode;
    depth: number;
    default_confirmation_mode: ConfirmationMode;
    default_confirmations: number;
    discovered_at: string | null;
    /** Whether endpoints added here may take part in payments. */
    live_roles: boolean;
  }[];
  blocked_hosts: string[];
  local: (NetworkStatus & { settled: number | null })[];
};
export type Network = Inventory["networks"][number];
export type Payload = Record<string, unknown>;
/** Sends an endpoint operation for the open network. */
export type Act = (op: string, payload?: Payload) => Promise<boolean>;

export function health(n: Node, monitoring = false) {
  if (!n.enabled) return "disabled";
  if (n.requested) return "testing";
  // Endpoints used for payments are checked even without monitoring.
  if (n.health === "unknown")
    return monitoring || n.role !== "monitor" ? "testing" : "untested";
  return n.health;
}
export const protocol = (n: Node) =>
  n.protocol ?? (n.url.startsWith("wss:") ? "WSS" : "HTTPS");

export function sourceLabel(source: string) {
  if (source === "seed") return "Built-in";
  if (source === "manual" || source === "operator") return "Manually Added";
  return "Auto-discovered";
}

export function roleRestriction(network: Network, node?: Node) {
  if (node?.deployed) return;
  if (!network.live_roles)
    return "Endpoints added on this network can only be monitored.";
}
export const title = (v: string) => v[0].toUpperCase() + v.slice(1);
export function latency(value: number | null) {
  return value == null ? "—" : value + " ms";
}
export const modeLabels = {
  confirmations: "Confirmations",
  safe: "Safe Block",
  finalized: "Finalized Block",
};
export const roleLabels: Record<Role, string> = {
  live: "Payments",
  fallback: "Fallback",
  subscribe: "Real-time Subscription",
  monitor: "Monitoring Only",
};
export const roles = Object.keys(roleLabels) as Role[];

export function rolesFor(protocol: string): Role[] {
  return protocol.startsWith("WS")
    ? ["subscribe", "monitor"]
    : ["live", "fallback", "monitor"];
}
