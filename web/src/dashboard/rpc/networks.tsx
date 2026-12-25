import { chainName, NetworkIcon } from "@/components/asset-icon";
import { Badge, Table } from "@/components/table";
import { Button } from "@/components/ui/button";
import { date, t } from "@/i18n";
import { chainState, lag, successRate, urgency } from "../network-status";
import { health, latency, modeLabels, type Inventory } from "./node";

/** Every network with its health, the ones that need attention first. */
export function Networks({
  data,
  search,
  open,
}: {
  data: Inventory;
  search: string;
  open: (chain: number) => void;
}) {
  const local = new Map(data.local.map((row) => [row.chain, row]));
  const rank = (chain: number) => {
    const row = local.get(chain);
    return row ? urgency(row) : Infinity;
  };
  const networks = data.networks
    .filter((n) =>
      (chainName(n.chain) + " " + n.chain).toLowerCase().includes(search),
    )
    .sort((a, b) => rank(a.chain) - rank(b.chain) || a.chain - b.chain);
  return (
    <Table
      stacked
      label="Networks"
      emptyText={data.networks.length ? "No Matches" : "No Networks Yet"}
      headers={[
        "Network",
        "Status",
        "Healthy Endpoints",
        "Lag",
        "Success Rate",
        "Confirmations",
        "Monitoring",
        "",
      ]}
      empty={!networks.length}
    >
      {networks.map((n) => {
        const nodes = data.nodes.filter((v) => v.chain === n.chain);
        const row = local.get(n.chain);
        return (
          <tr key={n.chain}>
            <td>
              <button className="net-label" onClick={() => open(n.chain)}>
                <NetworkIcon chain={n.chain} />
                {chainName(n.chain)} <small>#{n.chain}</small>
              </button>
            </td>
            <td data-label={t("Status")}>
              {row ? <Badge status={chainState(row)} /> : "—"}
              {row?.updated && chainState(row) !== "healthy" && (
                <small>{date(row.updated)}</small>
              )}
            </td>
            <td data-label={t("Healthy Endpoints")}>
              {nodes.filter((v) => health(v) === "healthy").length} /{" "}
              {nodes.length}
            </td>
            <td data-label={t("Lag")}>
              {row ? lag(row) : "—"}
              {row && (
                <small>
                  {row.height ?? "—"} / {row.head ?? "—"}
                </small>
              )}
            </td>
            <td data-label={t("Success Rate")}>
              {row ? successRate(row) : "—"}
              {row && <small>{latency(row.latency)}</small>}
            </td>
            <td data-label={t("Confirmations")}>
              {n.mode === "confirmations" ? n.depth : t(modeLabels[n.mode])}
            </td>
            <td data-label={t("Monitoring")}>
              {t(n.monitoring ? "Enabled" : "Disabled")}
            </td>
            <td>
              <Button variant="outline" size="sm" onClick={() => open(n.chain)}>
                {t("Manage")}
              </Button>
            </td>
          </tr>
        );
      })}
    </Table>
  );
}
