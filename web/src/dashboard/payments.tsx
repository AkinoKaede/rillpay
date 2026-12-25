import { Address } from "@/components/address";
import { chainName } from "@/components/asset-icon";
import { Badge, Table } from "@/components/table";
import { date, t } from "@/i18n";
import { reviewReasons } from "@/lib/review-reasons";
import type { Dashboard } from "@/lib/types";
import { assetLabel } from "./asset-label";
import { OrderLink } from "./order-link";
import { Pager } from "./pager";

export function Payments({
  data,
  cursor,
  filtered,
  paginate,
  openOrder,
}: {
  data: Dashboard;
  cursor: string;
  filtered: boolean;
  paginate: (cursor: string) => void;
  openOrder: (id: string) => void;
}) {
  const emptyText = cursor
    ? "End of List"
    : filtered
      ? "No Matches"
      : "No Payments Yet";
  return (
    <>
      <Table
        label="Payments"
        stacked
        headers={[
          "Order",
          "Asset",
          "Amount",
          "Status",
          "Transaction",
          "Received",
        ]}
        empty={!data.transfers.length}
        emptyText={emptyText}
      >
        {data.transfers.map((v) => (
          <tr key={[v.order_id, v.chain, v.tx, v.idx, v.contract].join(":")}>
            <td>
              <OrderLink id={v.order_id} open={openOrder} />
            </td>
            <td data-label={t("Asset")}>
              {v.asset ? assetLabel(data, v.asset) : chainName(v.chain)}
              {v.contract && (
                <small>
                  <Address value={v.contract} />
                </small>
              )}
            </td>
            <td data-label={t("Amount")}>
              {v.amount ?? v.units + " " + t("Base Units")}
            </td>
            <td data-label={t("Status")}>
              <Badge status={v.status} />
              {v.reason && (
                <small>{t(reviewReasons[v.reason] ?? "Review")}</small>
              )}
            </td>
            <td data-label={t("Transaction")}>
              <Address value={v.tx} />
            </td>
            <td data-label={t("Received")}>{date(v.observed)}</td>
          </tr>
        ))}
      </Table>
      <Pager {...{ cursor, paginate }} next={data.next} />
    </>
  );
}
