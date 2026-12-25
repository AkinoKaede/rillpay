import { ArrowUpRight, ChevronRight } from "lucide-react";
import { Table } from "@/components/table";
import { OrderBadge } from "../orders";
import { Button } from "@/components/ui/button";
import { amount, date, t } from "@/i18n";
import type { Summary } from "./types";
import type { Go } from "./overview";

export function RecentOrders({
  orders,
  period,
  go,
}: {
  orders: Summary["recent"];
  period: Record<string, string>;
  go: Go;
}) {
  return (
    <section className="panel recent">
      <div className="pair">
        <h3>{t("Recent Orders")}</h3>
        <Button variant="ghost" size="sm" onClick={() => go("Orders", period)}>
          {t("View")}
          <ChevronRight />
        </Button>
      </div>
      <Table
        label="Recent Orders"
        stacked
        headers={["Order", "Amount", "Status", "Created"]}
        empty={!orders.length}
        emptyText="No Orders in This Period"
      >
        {orders.map((o) => (
          <tr key={o.id}>
            <td>
              <button
                className="link"
                onClick={() => go("Orders", { id: o.id })}
              >
                {o.id}
                <ArrowUpRight size={14} />
              </button>
              {o.id !== o.reference && <small>{o.reference}</small>}
            </td>
            <td data-label={t("Amount")}>{amount(o.amount, o.fiat)}</td>
            <td data-label={t("Status")}>
              <OrderBadge order={o} />
            </td>
            <td data-label={t("Created")}>{date(o.created)}</td>
          </tr>
        ))}
      </Table>
    </section>
  );
}
