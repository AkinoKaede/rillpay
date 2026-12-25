import { Button } from "@/components/ui/button";
import { Menu } from "@/components/menu";
import { Table, Badge } from "@/components/table";
import { amount, date, received, t } from "@/i18n";
import { copy } from "@/lib/clipboard";
import type { Dashboard as Data } from "@/lib/types";
import {
  ArrowUpRight,
  CircleX,
  Ellipsis,
  Link2,
  QrCode,
  Webhook,
} from "lucide-react";

export function Orders({
  data,
  deposit,
  canWrite,
  cursor,
  filtered,
  paginate,
  show,
  setResult,
  openAddresses,
  openDeliveries,
}: {
  data: Data;
  deposit: boolean;
  canWrite: boolean;
  cursor: string;
  filtered: boolean;
  paginate: (value: string) => void;
  show: (label: string) => void;
  setResult: (value: Record<string, string>) => void;
  openDeliveries?: (id: string) => void;
  openAddresses: (account: string) => void;
}) {
  const orders = data.orders.filter(
    (order) => order.kind === (deposit ? "deposit" : "payment"),
  );
  const closing = deposit ? "Close Deposit Account" : "Close Order";
  const emptyText = cursor
    ? "End of List"
    : filtered
      ? "No Matches"
      : deposit
        ? "Deposit accounts created through the API appear here."
        : "Orders created through the API appear here.";
  return (
    <>
      <Table
        label={deposit ? "Deposits" : "Orders"}
        stacked
        headers={[
          deposit ? "Account" : "Order",
          deposit ? "Minimum Deposit" : "Amount",
          "Received",
          deposit ? "Credited" : "Status",
          "Created",
          "",
        ]}
        empty={!orders.length}
        emptyText={emptyText}
      >
        {orders.map((o) => {
          const link = o.token ? location.origin + "/pay/" + o.token : null;
          return (
            <tr key={o.id}>
              <td>
                {link ? (
                  <a
                    className="link"
                    href={link}
                    target="_blank"
                    rel="noreferrer"
                  >
                    {o.id}
                    <ArrowUpRight size={14} />
                  </a>
                ) : (
                  <button className="link" onClick={() => openAddresses(o.id)}>
                    {o.id}
                  </button>
                )}
                {o.reference !== o.id && <small>{o.reference}</small>}
              </td>
              <td data-label={t(deposit ? "Minimum Deposit" : "Amount")}>
                {deposit ? t("Per Token") : amount(o.amount, o.fiat)}
              </td>
              <td data-label={t("Received")}>
                {received(o.paid, o.fiat, o.deposit_precision)}
              </td>
              <td data-label={t(deposit ? "Credited" : "Status")}>
                {deposit ? (
                  amount(o.credited, o.fiat)
                ) : (
                  <Badge status={o.status} />
                )}
              </td>
              <td data-label={t("Created")}>{date(o.created)}</td>
              <td>
                <Menu
                  trigger={
                    <Button variant="ghost" size="icon" aria-label={t("More")}>
                      <Ellipsis />
                    </Button>
                  }
                  items={[
                    link
                      ? {
                          label: (
                            <>
                              <Link2 />
                              {t("Copy Payment Link")}
                            </>
                          ),
                          action: () => copy(link),
                        }
                      : {
                          label: (
                            <>
                              <QrCode />
                              {t("View Addresses")}
                            </>
                          ),
                          action: () => openAddresses(o.id),
                        },
                    ...(openDeliveries
                      ? [
                          {
                            label: (
                              <>
                                <Webhook />
                                {t("Webhook Deliveries")}
                              </>
                            ),
                            action: () => openDeliveries(o.id),
                          },
                        ]
                      : []),
                    ...(canWrite && o.status === "open"
                      ? [
                          {
                            label: (
                              <>
                                <CircleX />
                                {t(closing)}
                              </>
                            ),
                            action: () => {
                              setResult({ id: o.id });
                              show(closing);
                            },
                          },
                        ]
                      : []),
                  ]}
                />
              </td>
            </tr>
          );
        })}
      </Table>
      <div className="actions">
        {cursor && (
          <Button variant="outline" onClick={() => paginate("")}>
            {t("Latest")}
          </Button>
        )}
        {data.orders.length === 50 && (
          <Button
            variant="outline"
            onClick={() => paginate(data.orders.at(-1)!.id)}
          >
            {t("Next")}
          </Button>
        )}
      </div>
    </>
  );
}
