import { ListSearch } from "./list-search";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeftRight, Landmark } from "lucide-react";
import { Address } from "@/components/address";
import { chainName, Icon } from "@/components/asset-icon";
import { ErrorState } from "@/components/error-state";
import { RowMenu } from "@/components/menu";
import { Badge, Table } from "@/components/table";
import { LoadingRows } from "@/components/loading";
import { date, received, t } from "@/i18n";
import { api } from "@/lib/api";
import type { Dashboard as Data, Pagination as PageMeta } from "@/lib/types";
import { OrderLink } from "./order-link";
import { Pagination } from "./pagination";

type Row = {
  address: string;
  slot: number;
  slots: number;
  order_id: string;
  reference: string;
  fiat: string;
  status: string;
  received: string;
  last_received: string | null;
  assets: { id: string; asset: string; balance: string; sweeping: boolean }[];
};

export function Addresses({
  data,
  applicationId,
  canWrite,
  search,
  cursor,
  pageNumber,
  navigate,
  act,
  openOrder,
  openPayments,
}: {
  data: Data;
  applicationId: string;
  canWrite: boolean;
  search: string;
  cursor: string;
  pageNumber: number;
  navigate: (
    search: string,
    opts?: { cursor?: string; pageNumber?: number },
  ) => void;
  act: (op: string, payload: Record<string, unknown>) => Promise<void>;
  openOrder: (id: string) => void;
  openPayments: (id: string) => void;
}) {
  const query = useQuery({
    // Under "overview", so live events refresh this list too.
    queryKey: [
      "overview",
      applicationId,
      "addresses",
      search,
      cursor,
      pageNumber,
    ],
    queryFn: () =>
      api<{ addresses: Row[]; next: string | null; pagination?: PageMeta }>(
        "addresses",
        {
          application_id: applicationId,
          search,
          cursor,
          ...(cursor ? {} : { page: pageNumber }),
        },
      ),
    placeholderData: (previous, last) =>
      last?.queryKey[1] === applicationId ? previous : undefined,
    refetchInterval: 30000,
  });
  const rows = query.data?.addresses ?? [];

  async function sweep(id: string) {
    await act("sweep", { id });
    await query.refetch();
  }
  function actions(row: Row) {
    const items: {
      label: React.ReactNode;
      action: () => void;
      disabled?: boolean;
    }[] = [
      {
        label: (
          <>
            <ArrowLeftRight />
            {t("View Payments")}
          </>
        ),
        action: () => openPayments(row.order_id),
      },
    ];
    if (!canWrite) return items;
    for (const held of row.assets) {
      if (Number(held.balance) <= 0 || held.sweeping) continue;
      const asset = data.assets.find((a) => a.id === held.asset);
      items.push({
        label: (
          <>
            <Landmark />
            {t("Sweep {asset}", {
              asset: asset
                ? `${asset.symbol} (${chainName(asset.chain)})`
                : held.asset,
            })}
          </>
        ),
        action: () => void sweep(held.id),
      });
    }
    return items;
  }

  return (
    <>
      <ListSearch
        search={search}
        hint="Address, Account or Customer ID"
        navigate={(next) => navigate(next)}
      />
      {query.isPending ? (
        <LoadingRows />
      ) : query.error && !query.data ? (
        <ErrorState error={query.error} retry={() => query.refetch()} />
      ) : (
        <Table
          label="Deposit Addresses"
          stacked
          headers={[
            "Address",
            "Account",
            "Balance",
            "Received",
            "Last Received",
            "Status",
            "",
          ]}
          empty={!rows.length}
          emptyText={
            search
              ? "No addresses match this search."
              : "An address appears here after a customer opens a deposit account and chooses an asset."
          }
        >
          {rows.map((row) => {
            const held = row.assets.filter((a) => Number(a.balance) > 0);
            return (
              <tr key={row.address}>
                <td>
                  <span className="inline-flex items-center gap-1">
                    <Address value={row.address} />
                  </span>
                  {row.slots > 1 && (
                    <small>
                      {t("Address {slot} of {total}", {
                        slot: row.slot,
                        total: row.slots,
                      })}
                    </small>
                  )}
                </td>
                <td data-label={t("Account")}>
                  <div>
                    {row.reference !== row.order_id && row.reference}
                    <OrderLink id={row.order_id} open={openOrder} />
                  </div>
                </td>
                <td data-label={t("Balance")}>
                  {held.length ? (
                    <div className="grid gap-2">
                      {held.map((a) => {
                        const asset = data.assets.find((v) => v.id === a.asset);
                        return (
                          <div key={a.id} className="flex items-center gap-3">
                            {asset && <Icon asset={asset} />}
                            <span>
                              {a.balance} {asset?.symbol ?? a.asset}
                              <small>
                                {a.sweeping
                                  ? t("Sweeping")
                                  : asset && chainName(asset.chain)}
                              </small>
                            </span>
                          </div>
                        );
                      })}
                    </div>
                  ) : (
                    "0"
                  )}
                </td>
                <td data-label={t("Received")}>
                  {received(row.received, row.fiat)}
                </td>
                <td data-label={t("Last Received")}>
                  {row.last_received
                    ? date(row.last_received)
                    : t("No Payments Yet")}
                </td>
                <td data-label={t("Status")}>
                  <Badge
                    status={row.status === "open" ? "active" : row.status}
                  />
                </td>
                <td>
                  <RowMenu items={actions(row)} />
                </td>
              </tr>
            );
          })}
        </Table>
      )}
      <Pagination
        pagination={query.data?.pagination}
        itemCount={rows.length}
        cursor={cursor}
        next={query.data?.next}
        busy={query.isPlaceholderData}
        onPage={(nextPage) => navigate(search, { pageNumber: nextPage })}
        onCursor={(nextCursor) => navigate(search, { cursor: nextCursor })}
      />
    </>
  );
}
