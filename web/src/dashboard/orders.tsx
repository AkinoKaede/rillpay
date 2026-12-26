import { useState, type MouseEvent } from "react";
import { RowMenu } from "@/components/menu";
import { Table, Badge } from "@/components/table";
import { amount, date, received, t } from "@/i18n";
import { copy } from "@/lib/clipboard";
import type { Dashboard as Data, Order } from "@/lib/types";
import { useOrderExpiry } from "@/lib/use-order-expiry";
import { OrderDrawer } from "./order-drawer";
import { Pagination } from "./pagination";
import {
  ArrowLeftRight,
  ArrowUpRight,
  CircleX,
  Eye,
  Link2,
  QrCode,
  Webhook,
} from "lucide-react";

export function OrderBadge({
  order,
}: {
  order: Pick<Order, "status" | "expires_at">;
}) {
  const expired = useOrderExpiry(order);
  return <Badge status={expired ? "expired" : order.status} />;
}

function isInteractiveTarget(target: EventTarget | null) {
  return (
    target instanceof HTMLElement &&
    !!target.closest("a, button, input, select, textarea, [role='menuitem']")
  );
}

export function Orders({
  data,
  applicationId,
  deposit,
  canWrite,
  cursor,
  busy,
  filtered,
  paginate,
  onPage,
  show,
  setResult,
  openAddresses,
  openCheckout,
  openPayments,
  openWebhooks,
}: {
  data: Data;
  applicationId: string;
  deposit: boolean;
  canWrite: boolean;
  cursor: string;
  busy?: boolean;
  filtered: boolean;
  paginate: (value: string) => void;
  onPage: (page: number) => void;
  show: (label: string) => void;
  setResult: (value: Record<string, string>) => void;
  openWebhooks?: (id: string) => void;
  openAddresses: (account: string) => void;
  openCheckout?: (token: string) => void;
  openPayments: (id: string) => void;
}) {
  const [inspectingId, setInspectingId] = useState<string>();
  const orders = data.orders.filter(
    (order) => order.kind === (deposit ? "deposit" : "payment"),
  );
  const inspected = orders.find((o) => o.id === inspectingId);
  const closing = deposit ? "Close Deposit Account" : "Close Order";
  const emptyText = cursor
    ? "End of List"
    : filtered
      ? "No Matches"
      : deposit
        ? "Deposit accounts created through the API appear here."
        : "Orders created through the API appear here.";

  function inspectRow(event: MouseEvent<HTMLTableRowElement>, id: string) {
    if (isInteractiveTarget(event.target)) return;
    if (window.getSelection()?.toString()) return;
    setInspectingId(id);
  }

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
            <tr
              key={o.id}
              className="row-inspectable"
              onClick={(event) => inspectRow(event, o.id)}
            >
              <td>
                {link && o.token ? (
                  <a
                    className="link"
                    href={link}
                    onClick={(event) => {
                      if (
                        !openCheckout ||
                        event.metaKey ||
                        event.ctrlKey ||
                        event.shiftKey ||
                        event.altKey ||
                        event.button !== 0
                      )
                        return;
                      event.preventDefault();
                      openCheckout(o.token!);
                    }}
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
                {deposit && o.status === "closed" && <Badge status="closed" />}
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
                  <OrderBadge order={o} />
                )}
              </td>
              <td data-label={t("Created")}>{date(o.created)}</td>
              <td>
                <RowMenu
                  items={[
                    {
                      label: (
                        <>
                          <Eye />
                          {t("Inspect")}
                        </>
                      ),
                      action: () => setInspectingId(o.id),
                    },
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
                    {
                      label: (
                        <>
                          <ArrowLeftRight />
                          {t("View Payments")}
                        </>
                      ),
                      action: () => openPayments(o.id),
                    },
                    ...(openWebhooks
                      ? [
                          {
                            label: (
                              <>
                                <Webhook />
                                {t("Webhook Deliveries")}
                              </>
                            ),
                            action: () => openWebhooks(o.id),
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
      <Pagination
        pagination={data.pagination}
        itemCount={orders.length}
        cursor={cursor}
        next={data.next}
        busy={busy}
        onPage={onPage}
        onCursor={paginate}
      />
      {inspected && (
        <OrderDrawer
          order={inspected}
          data={data}
          applicationId={applicationId}
          deposit={deposit}
          canWrite={canWrite}
          close={() => setInspectingId(undefined)}
          openCheckout={openCheckout}
          openAddresses={openAddresses}
          openPayments={openPayments}
          openWebhooks={openWebhooks}
          onCloseOrder={() => {
            setResult({ id: inspected.id });
            show(closing);
          }}
        />
      )}
    </>
  );
}
