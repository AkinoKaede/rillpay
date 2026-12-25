import { chainName, NetworkIcon } from "@/components/asset-icon";
import { Badge, Table } from "@/components/table";
import { Button } from "@/components/ui/button";
import { date, t } from "@/i18n";
import { chainState } from "../network-status";
import { health, latency, modeLabels, protocol, type Inventory } from "./node";

export function Networks({
  data,
  search,
  open,
}: {
  data: Inventory;
  search: string;
  open: (chain: number) => void;
}) {
  const networks = data.networks.filter((n) =>
    (chainName(n.chain) + " " + n.chain).toLowerCase().includes(search),
  );
  return (
    <>
      <h3>{t("Networks")}</h3>
      <Table
        label="Networks"
        emptyText="No Matches"
        headers={[
          "Network",
          "Candidates",
          "Healthy",
          "Providers",
          "HTTPS / WSS",
          "Confirmations",
          "Monitoring",
          "",
        ]}
        empty={!networks.length}
      >
        {networks.map((n) => {
          const candidates = data.nodes.filter((v) => v.chain === n.chain);
          const http = candidates.filter((v) => protocol(v) === "HTTPS").length;
          return (
            <tr key={n.chain}>
              <td>
                <button className="net-label" onClick={() => open(n.chain)}>
                  <NetworkIcon chain={n.chain} />
                  {chainName(n.chain)} <small>#{n.chain}</small>
                </button>
              </td>
              <td>{candidates.length}</td>
              <td>
                {candidates.filter((v) => health(v) === "healthy").length}
              </td>
              <td>{new Set(candidates.map((v) => v.provider)).size}</td>
              <td>
                {http} / {candidates.length - http}
              </td>
              <td>
                {n.mode === "confirmations" ? n.depth : t(modeLabels[n.mode])}
              </td>
              <td>{t(n.monitoring ? "Enabled" : "Disabled")}</td>
              <td>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => open(n.chain)}
                >
                  {t("Manage")}
                </Button>
              </td>
            </tr>
          );
        })}
      </Table>
      <h3>{t("RPC Health")}</h3>
      <Table
        label="RPC Health"
        headers={[
          "Network",
          "Status",
          "Head",
          "Scanned",
          "Lag",
          "Latency",
          "Success Rate",
          "Updated",
        ]}
        empty={!data.local.length}
        emptyText="No Networks Yet"
      >
        {data.local.map((n) => (
          <tr key={n.chain}>
            <td>{chainName(n.chain)}</td>
            <td>
              <Badge status={chainState(n)} />
            </td>
            <td>{n.head ?? "—"}</td>
            <td>{n.height ?? "—"}</td>
            <td>
              {n.height != null && n.head != null ? n.head - n.height : "—"}
            </td>
            <td>{latency(n.latency)}</td>
            <td>
              {n.success || n.failure
                ? (
                    ((n.success ?? 0) * 100) /
                    ((n.success ?? 0) + (n.failure ?? 0))
                  ).toFixed(1) + "%"
                : "—"}
            </td>
            <td>{n.updated ? date(n.updated) : "—"}</td>
          </tr>
        ))}
      </Table>
    </>
  );
}
