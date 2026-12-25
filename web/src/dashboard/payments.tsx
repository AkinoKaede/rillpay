import { Address } from "@/components/address";
import { chainName } from "@/components/asset-icon";
import { Badge, Table } from "@/components/table";
import { date, t } from "@/i18n";
import { reviewReasons } from "@/lib/review-reasons";
import type { Dashboard } from "@/lib/types";
import { assetLabel } from "./asset-label";

export function Payments({
  data,
  filtered,
}: {
  data: Dashboard;
  filtered: boolean;
}) {
  return (
    <Table
      label="Payments"
      headers={[
        "Order",
        "Asset",
        "Amount",
        "Status",
        "Transaction",
        "Received",
      ]}
      empty={!data.transfers.length}
      emptyText={filtered ? "No Matches" : "No Payments Yet"}
    >
      {data.transfers.map((v) => (
        <tr key={v.chain + v.tx + v.idx}>
          <td>{v.order_id}</td>
          <td>
            {v.asset ? assetLabel(data, v.asset) : chainName(v.chain)}
            {v.contract && (
              <small>
                <Address value={v.contract} />
              </small>
            )}
          </td>
          <td>{v.amount ?? v.units + " " + t("Base Units")}</td>
          <td>
            <Badge status={v.status} />
            {v.reason && (
              <small>{t(reviewReasons[v.reason] ?? "Review")}</small>
            )}
          </td>
          <td>
            <Address value={v.tx} />
          </td>
          <td>{date(v.observed)}</td>
        </tr>
      ))}
    </Table>
  );
}
