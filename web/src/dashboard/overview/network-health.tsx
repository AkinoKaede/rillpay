import { ChevronRight } from "lucide-react";
import { chainName, NetworkIcon } from "@/components/asset-icon";
import { ScrollArea } from "@/components/scroll-area";
import { Badge } from "@/components/table";
import { Button } from "@/components/ui/button";
import { t } from "@/i18n";
import { chainState, type NetworkStatus } from "../network-status";

const severity = ["down", "degraded", "unknown"];
const urgency = (row: NetworkStatus) => severity.indexOf(chainState(row));

/** Counts healthy networks and names only the ones that need attention. */
export function NetworkHealth({
  networks,
  open,
}: {
  networks: NetworkStatus[];
  open?: () => void;
}) {
  const failing = networks
    .filter((n) => chainState(n) !== "healthy")
    .sort((a, b) => urgency(a) - urgency(b));
  return (
    <div className="panel widget">
      <div className="pair">
        <h3>{t("RPC Health")}</h3>
        {open && (
          <Button variant="ghost" size="sm" onClick={open}>
            {t("View")}
            <ChevronRight />
          </Button>
        )}
      </div>
      <div className="pair">
        {t("Healthy")}
        <b>
          {networks.length - failing.length} / {networks.length}
        </b>
      </div>
      {failing.length > 0 && (
        <ScrollArea label={t("RPC Health")} className="network-scroll">
          {failing.map((n) => (
            <div key={n.chain} className="metric-row">
              <NetworkIcon chain={n.chain} />
              <span>{chainName(n.chain)}</span>
              <Badge status={chainState(n)} />
            </div>
          ))}
        </ScrollArea>
      )}
    </div>
  );
}
