import { useQuery } from "@tanstack/react-query";
import {
  ArrowLeftRight,
  ArrowUpRight,
  CircleX,
  Link2,
  LoaderCircle,
  QrCode,
  Webhook,
} from "lucide-react";
import { Address, Copy } from "@/components/address";
import { chainName, NetworkIcon } from "@/components/asset-icon";
import { DetailList, DetailRow } from "@/components/details";
import { Drawer } from "@/components/modal";
import { Badge } from "@/components/table";
import { Button } from "@/components/ui/button";
import { amount, date, outstanding, received, t } from "@/i18n";
import { api } from "@/lib/api";
import { copy } from "@/lib/clipboard";
import type { Dashboard, Order } from "@/lib/types";
import { assetLabel } from "./asset-label";
import { OrderBadge } from "./orders";

type OrderPayments = {
  transfers?: Dashboard["transfers"];
};

export function OrderDrawer({
  order,
  data,
  applicationId,
  deposit,
  canWrite,
  close,
  openCheckout,
  openAddresses,
  openPayments,
  openWebhooks,
  onCloseOrder,
}: {
  order: Order;
  data: Dashboard;
  applicationId: string;
  deposit: boolean;
  canWrite: boolean;
  close: () => void;
  openCheckout?: (token: string) => void;
  openAddresses: (id: string) => void;
  openPayments: (id: string) => void;
  openWebhooks?: (id: string) => void;
  onCloseOrder: () => void;
}) {
  const link = order.token ? location.origin + "/pay/" + order.token : null;
  const query = useQuery({
    queryKey: ["order-drawer-payments", applicationId, order.id],
    queryFn: () =>
      api<OrderPayments>("overview", {
        application_id: applicationId,
        sections: ["payments"],
        filter: { id: order.id },
        search_payments: true,
        page_size: 20,
      }),
    refetchInterval: 15000,
  });
  const transfers = query.data?.transfers ?? [];

  return (
    <Drawer title={deposit ? "Deposit Account" : "Order Details"} close={close}>
      <div className="grid min-w-0 gap-5 text-sm [overflow-wrap:anywhere]">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0">
            <div className="flex items-center gap-2 font-mono text-sm font-semibold">
              <span>{order.id}</span>
              <Copy text={order.id} />
            </div>
            {order.reference !== order.id && (
              <small className="mt-0.5 block text-muted-foreground">
                {order.reference}
              </small>
            )}
          </div>
          <OrderBadge order={order} />
        </div>

        <DetailList className="border-y py-3 tabular-nums">
          <DetailRow label={deposit ? "Minimum Deposit" : "Amount"}>
            <b>{deposit ? t("Per Token") : amount(order.amount, order.fiat)}</b>
          </DetailRow>
          <DetailRow label="Received">
            <b>{received(order.paid, order.fiat, order.deposit_precision)}</b>
          </DetailRow>
          {!deposit &&
            order.status === "open" &&
            Number(order.paid) > 0 &&
            Number(order.remaining) > 0 && (
              <DetailRow label="Remaining Balance">
                <b>{outstanding(order.remaining, order.fiat)}</b>
              </DetailRow>
            )}
          {deposit && (
            <DetailRow label="Credited">
              <b>{amount(order.credited, order.fiat)}</b>
            </DetailRow>
          )}
          <DetailRow label="Created">{date(order.created)}</DetailRow>
          {order.expires_at && (
            <DetailRow label="Expires">{date(order.expires_at)}</DetailRow>
          )}
        </DetailList>

        <div className="flex flex-wrap gap-2">
          {link && order.token ? (
            <>
              <Button
                variant="outline"
                size="sm"
                onClick={() => {
                  if (openCheckout) {
                    close();
                    openCheckout(order.token!);
                  } else {
                    window.open(link, "_blank", "noreferrer");
                  }
                }}
              >
                <ArrowUpRight />
                {t("Open Payment Page")}
              </Button>
              <Button
                variant="outline"
                size="sm"
                onClick={() => void copy(link)}
              >
                <Link2 />
                {t("Copy Payment Link")}
              </Button>
            </>
          ) : (
            <Button
              variant="outline"
              size="sm"
              onClick={() => {
                close();
                openAddresses(order.id);
              }}
            >
              <QrCode />
              {t("View Addresses")}
            </Button>
          )}
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              close();
              openPayments(order.id);
            }}
          >
            <ArrowLeftRight />
            {t("View Payments")}
          </Button>
          {openWebhooks && (
            <Button
              variant="outline"
              size="sm"
              onClick={() => {
                close();
                openWebhooks(order.id);
              }}
            >
              <Webhook />
              {t("Webhook Deliveries")}
            </Button>
          )}
          {canWrite && order.status === "open" && (
            <Button
              variant="outline"
              size="sm"
              onClick={() => {
                close();
                onCloseOrder();
              }}
            >
              <CircleX />
              {t(deposit ? "Close Deposit Account" : "Close Order")}
            </Button>
          )}
        </div>

        <section className="grid gap-3">
          <div className="flex items-center justify-between">
            <h3 className="text-[13px] font-semibold text-foreground">
              {t("Payments")}
            </h3>
            {query.isFetching && (
              <LoaderCircle
                size={14}
                className="animate-spin text-muted-foreground"
                aria-label={t("Loading")}
              />
            )}
          </div>
          {!query.isPending && transfers.length === 0 && (
            <p className="rounded-lg border border-border bg-secondary/40 px-3 py-4 text-center text-xs text-muted-foreground">
              {t("No Payments Yet")}
            </p>
          )}
          {transfers.length > 0 && (
            <ul className="grid gap-2">
              {transfers.map((tx) => (
                <li
                  key={[tx.order_id, tx.chain, tx.tx, tx.idx, tx.contract].join(
                    ":",
                  )}
                  className="grid gap-2 rounded-xl border border-border bg-card p-3"
                >
                  <div className="flex items-center justify-between gap-2">
                    {tx.asset ? (
                      assetLabel(data, tx.asset)
                    ) : (
                      <span className="asset-inline">
                        <NetworkIcon chain={tx.chain} />
                        <span>{chainName(tx.chain)}</span>
                      </span>
                    )}
                    <Badge status={tx.status} />
                  </div>
                  <div className="flex flex-wrap items-center justify-between gap-2 text-xs tabular-nums">
                    <b className="text-sm font-semibold">
                      {tx.amount ??
                        t("{amount} Base Units", { amount: tx.units ?? "—" })}
                    </b>
                    <span className="text-muted-foreground">
                      {date(tx.observed)}
                    </span>
                  </div>
                  <div className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
                    <Address value={tx.tx} />
                  </div>
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>
    </Drawer>
  );
}
