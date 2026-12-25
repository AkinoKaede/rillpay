import { Webhook } from "lucide-react";
import { Address } from "@/components/address";
import { chainName } from "@/components/asset-icon";
import { Badge, Table } from "@/components/table";
import { Button } from "@/components/ui/button";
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
  openWebhooks,
}: {
  data: Dashboard;
  cursor: string;
  filtered: boolean;
  paginate: (cursor: string) => void;
  openOrder: (id: string) => void;
  openWebhooks?: (tx: string) => void;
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
          ...(openWebhooks ? [""] : []),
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
              {v.amount ?? t("{amount} Base Units", { amount: v.units ?? "—" })}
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
            {openWebhooks && (
              <td>
                <Button
                  variant="ghost"
                  size="icon"
                  aria-label={t("Webhook Deliveries")}
                  title={t("Webhook Deliveries")}
                  onClick={() => openWebhooks(v.tx)}
                >
                  <Webhook />
                </Button>
              </td>
            )}
          </tr>
        ))}
      </Table>
      <Pager {...{ cursor, paginate }} next={data.next} />
    </>
  );
}
