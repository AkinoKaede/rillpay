import { ListSearch } from "./list-search";
import { useQuery } from "@tanstack/react-query";
import { Ellipsis, Landmark } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Address } from "@/components/address";
import { chainName, Icon } from "@/components/asset-icon";
import { Menu } from "@/components/menu";
import { Badge, Table } from "@/components/table";
import { LoadingRows } from "@/components/loading";
import { date, received, t } from "@/i18n";
import { api } from "@/lib/api";
import { explain } from "@/lib/errors";
import type { Dashboard as Data } from "@/lib/types";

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
  navigate,
  act,
}: {
  data: Data;
  applicationId: string;
  canWrite: boolean;
  search: string;
  cursor: string;
  navigate: (search: string, cursor?: string) => void;
  act: (op: string, payload: Record<string, unknown>) => Promise<void>;
}) {
  const query = useQuery({
    // Under "overview", so live events refresh this list too.
    queryKey: ["overview", applicationId, "addresses", search, cursor],
    queryFn: () =>
      api<{ addresses: Row[]; next: string | null }>("addresses", {
        application_id: applicationId,
        search,
        cursor,
      }),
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
    }[] = [];
    if (!canWrite) return items;
    for (const held of row.assets) {
      if (Number(held.balance) <= 0 || held.sweeping) continue;
      const asset = data.assets.find((a) => a.id === held.asset);
      items.push({
        label: (
          <>
            <Landmark />
            {t("Sweep")}{" "}
            {asset ? `${asset.symbol} (${chainName(asset.chain)})` : held.asset}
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
        navigate={navigate}
      />
      {query.isPending ? (
        <LoadingRows />
      ) : query.error && !query.data ? (
        <div className="empty">
          <span role="alert">{explain(query.error)}</span>
          <Button onClick={() => query.refetch()}>{t("Retry")}</Button>
        </div>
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
            const items = actions(row);
            const held = row.assets.filter((a) => Number(a.balance) > 0);
            return (
              <tr key={row.address}>
                <td>
                  <span className="inline-flex items-center gap-1">
                    <Address value={row.address} />
                  </span>
                  {row.slots > 1 && (
                    <small>
                      {t("Address {slot} of {total}")
                        .replace("{slot}", String(row.slot))
                        .replace("{total}", String(row.slots))}
                    </small>
                  )}
                </td>
                <td data-label={t("Account")}>
                  {row.reference}
                  {row.reference !== row.order_id && (
                    <small>{row.order_id}</small>
                  )}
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
                  {!!items.length && (
                    <Menu
                      trigger={
                        <Button
                          variant="ghost"
                          size="icon"
                          aria-label={t("More")}
                        >
                          <Ellipsis />
                        </Button>
                      }
                      items={items}
                    />
                  )}
                </td>
              </tr>
            );
          })}
        </Table>
      )}
      <div className="actions">
        {cursor && (
          <Button variant="outline" onClick={() => navigate(search)}>
            {t("Latest")}
          </Button>
        )}
        {query.data?.next && (
          <Button
            variant="outline"
            disabled={query.isPlaceholderData}
            onClick={() => navigate(search, query.data.next ?? "")}
          >
            {t("Next")}
          </Button>
        )}
      </div>
    </>
  );
}
