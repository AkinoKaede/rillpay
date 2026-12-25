import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { explain } from "@/lib/errors";
import { chainName } from "@/components/asset-icon";
import { SweepSettings } from "./settings/settings-form";
import { Tabs } from "radix-ui";
import { Address } from "@/components/address";
import { Table } from "@/components/table";
import { Button } from "@/components/ui/button";
import { LoadingRows } from "@/components/loading";
import { date, labeled, t } from "@/i18n";
import type { Dashboard } from "@/lib/types";
import { assetLabel } from "./asset-label";
import type { Act } from "./act";
import { OrderLink } from "./order-link";
import { Wallets } from "./wallets";

type Props = {
  data: Dashboard;
  canWrite: boolean;
  act: Act;
  openOrder: (id: string) => void;
};

// The server lists at most this many balances.
const LIMIT = 100;

function Destinations({ networks }: Pick<Dashboard, "networks">) {
  const [selected, setSelected] = useState(networks[0]);
  const chain = networks.includes(selected) ? selected : networks[0];
  const { data, isPending, error } = useQuery({
    queryKey: ["destinations", chain],
    queryFn: () => api<string[]>("destinations", { chain }),
    enabled: chain !== undefined,
    refetchInterval: 30000,
  });
  if (chain === undefined) return null;
  return (
    <section className="panel">
      <div className="pair">
        <h3>{t("Hot Wallets")}</h3>
        <select
          aria-label={t("Network")}
          value={chain}
          onChange={(event) => setSelected(Number(event.target.value))}
        >
          {networks.map((id) => (
            <option key={id} value={id}>
              {chainName(id)}
            </option>
          ))}
        </select>
      </div>
      {isPending && <LoadingRows rows={2} />}
      {error && <p role="alert">{explain(error)}</p>}
      {data?.map((wallet) => (
        <div className="pair" key={wallet}>
          <Address value={wallet} full />
        </div>
      ))}
    </section>
  );
}

function Pending({ data, canWrite, act, openOrder }: Props) {
  const [sending, setSending] = useState<string>();
  async function sweep(id: string) {
    setSending(id);
    await act("sweep", { id });
    setSending(undefined);
  }
  return (
    <>
      <Destinations networks={data.networks} />
      <Table
        label="Sweeps"
        stacked
        headers={["Address", "Order", "Asset", "Balance", ""]}
        empty={!data.balances.length}
        emptyText="Nothing to Sweep"
      >
        {data.balances.map((b) => (
          <tr key={b.id}>
            <td>
              <Address value={b.address} />
            </td>
            <td data-label={t("Order")}>
              <OrderLink id={b.order_id} open={openOrder} />
            </td>
            <td data-label={t("Asset")}>{assetLabel(data, b.asset)}</td>
            <td data-label={t("Balance")}>
              {b.balance}
              {b.sweep_retry_at && (
                <small className="block">
                  {labeled("Next retry", date(b.sweep_retry_at))}
                </small>
              )}
            </td>
            <td>
              {canWrite && (
                <Button
                  variant="outline"
                  disabled={!!sending}
                  aria-busy={sending === b.id}
                  onClick={() => void sweep(b.id)}
                >
                  {t(sending === b.id ? "Sweeping" : "Sweep")}
                </Button>
              )}
            </td>
          </tr>
        ))}
      </Table>
      {data.balances.length >= LIMIT && (
        <p className="footnote">
          {t("Only the first 100 balances are shown. Sweep some to see more.")}
        </p>
      )}
    </>
  );
}

export function Sweeps({
  owner,
  tab,
  setTab,
  ...props
}: Props & { owner: boolean; tab: string; setTab: (tab: string) => void }) {
  if (!owner) return <Pending {...props} />;
  const shared = props.data.applications.length > 1 && (
    <p className="footnote">{t("Shared by all applications.")}</p>
  );
  return (
    <Tabs.Root value={tab} onValueChange={setTab}>
      <Tabs.List
        className="segments mb-5 w-fit max-w-full flex-wrap"
        aria-label={t("Sweeps")}
      >
        <Tabs.Trigger value="pending">{t("Pending Sweep")}</Tabs.Trigger>
        <Tabs.Trigger value="fees">{t("Fee Wallets")}</Tabs.Trigger>
        <Tabs.Trigger value="policy">{t("Settings")}</Tabs.Trigger>
      </Tabs.List>
      <Tabs.Content value="pending">
        <Pending {...props} />
      </Tabs.Content>
      <Tabs.Content value="fees">
        {shared}
        <Wallets />
      </Tabs.Content>
      <Tabs.Content value="policy" className="settings">
        {shared}
        <SweepSettings
          key={JSON.stringify(props.data.config)}
          config={props.data.config}
          save={(d) => props.act("sweep-settings", d)}
        />
      </Tabs.Content>
    </Tabs.Root>
  );
}
