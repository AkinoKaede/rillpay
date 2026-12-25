export type NetworkStatus = {
  chain: number;
  height: number | null;
  head: number | null;
  success: number | null;
  failure: number | null;
  latency: number | null;
  updated: string | null;
  stale: boolean;
};

export function chainState(row: NetworkStatus) {
  if (row.failure && !row.success) return "down";
  if (row.stale || (row.head == null && row.height != null)) return "stale";
  if (row.head == null || row.height == null) return "testing";
  return row.head > row.height + 3 || row.height > row.head
    ? "degraded"
    : "healthy";
}

const severity = ["down", "stale", "degraded", "testing", "healthy"];
/** Sorts the networks that need attention first. */
export const urgency = (row: NetworkStatus) =>
  severity.indexOf(chainState(row));

/** Blocks the gateway still has to scan. */
export function lag(row: NetworkStatus) {
  return row.stale || row.height == null || row.head == null
    ? "—"
    : String(Math.max(0, row.head - row.height));
}

export function successRate({ success, failure }: NetworkStatus) {
  const total = (success ?? 0) + (failure ?? 0);
  return total ? (((success ?? 0) * 100) / total).toFixed(1) + "%" : "—";
}
