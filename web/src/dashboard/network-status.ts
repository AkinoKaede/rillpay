export type NetworkStatus = {
  chain: number;
  height: number | null;
  head: number | null;
  success: number | null;
  failure: number | null;
  latency: number | null;
  updated: string | null;
};

export function chainState(row: NetworkStatus) {
  if (row.head == null || row.height == null) return "unknown";
  if (row.failure && !row.success) return "down";
  return row.head > row.height + 3 || row.height > row.head
    ? "degraded"
    : "healthy";
}
