import { useState } from "react";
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
import { PaymentReview } from "./payment-review";

export function Payments({
  data,
  canReview,
  applicationId,
  cursor,
  filtered,
  paginate,
  openOrder,
  openWebhooks,
}: {
  data: Dashboard;
  canReview: boolean;
  applicationId: string;
  cursor: string;
  filtered: boolean;
  paginate: (cursor: string) => void;
  openOrder: (id: string) => void;
  openWebhooks?: (tx: string) => void;
}) {
  const [selected, select] = useState<Dashboard["transfers"][number]>();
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
              {v.reason && !v.resolution && (
                <small>{t(reviewReasons[v.reason] ?? "Review")}</small>
              )}
              {v.resolution && <small>{date(v.resolution.at)}</small>}
            </td>
            <td data-label={t("Transaction")}>
              <Address value={v.tx} />
            </td>
            <td data-label={t("Received")}>{date(v.observed)}</td>
            {openWebhooks && (
              <td>
                <div className="flex flex-wrap items-center justify-end gap-1">
                  {v.status === "review" && canReview && (
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => select(v)}
                    >
                      {t("Review Payment")}
                    </Button>
                  )}
                  {v.resolution && (
                    <Button variant="ghost" size="sm" onClick={() => select(v)}>
                      {t("Review Details")}
                    </Button>
                  )}
                  <Button
                    variant="ghost"
                    size="icon"
                    aria-label={t("Webhook Deliveries")}
                    title={t("Webhook Deliveries")}
                    onClick={() => openWebhooks(v.tx)}
                  >
                    <Webhook />
                  </Button>
                </div>
              </td>
            )}
          </tr>
        ))}
      </Table>
      <Pager {...{ cursor, paginate }} next={data.next} />
      {selected && (canReview || selected.resolution) && (
        <PaymentReview
          {...{ applicationId, data }}
          payment={selected}
          close={() => select(undefined)}
        />
      )}
    </>
  );
}
