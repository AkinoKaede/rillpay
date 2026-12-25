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
import { date, t } from "@/i18n";
import type { Dashboard } from "@/lib/types";
import { assetLabel } from "./asset-label";
import type { Act } from "./act";
import { Wallets } from "./wallets";

type Props = { data: Dashboard; canWrite: boolean; act: Act };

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

function Pending({ data, canWrite, act }: Props) {
  return (
    <>
      <Destinations networks={data.networks} />
      <Table
        label="Sweeps"
        headers={["Address", "Asset", "Balance", ""]}
        empty={!data.balances.length}
        emptyText="Nothing to Sweep"
      >
        {data.balances.map((b) => (
          <tr key={b.id}>
            <td>
              <Address value={b.address} />
            </td>
            <td>{assetLabel(data, b.asset)}</td>
            <td>
              {b.balance}
              {b.sweep_retry_at && (
                <small className="block">
                  {t("Next retry")} {date(b.sweep_retry_at)}
                </small>
              )}
            </td>
            <td>
              {canWrite && (
                <Button
                  variant="outline"
                  onClick={() => act("sweep", { id: b.id })}
                >
                  {t("Sweep")}
                </Button>
              )}
            </td>
          </tr>
        ))}
      </Table>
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
  return (
    <Tabs.Root value={tab} onValueChange={setTab}>
      <Tabs.List
        className="segments mb-5 w-fit max-w-full flex-wrap"
        aria-label={t("Sweeps")}
      >
        <Tabs.Trigger value="pending">{t("Pending Sweep")}</Tabs.Trigger>
        <Tabs.Trigger value="fees">{t("Fee Wallets")}</Tabs.Trigger>
        <Tabs.Trigger value="policy">{t("Sweep Settings")}</Tabs.Trigger>
      </Tabs.List>
      <Tabs.Content value="pending">
        <Pending {...props} />
      </Tabs.Content>
      <Tabs.Content value="fees">
        <Wallets />
      </Tabs.Content>
      <Tabs.Content value="policy" className="settings">
        <SweepSettings
          key={JSON.stringify(props.data.config)}
          config={props.data.config}
          save={(d) => props.act("sweep-settings", d)}
        />
      </Tabs.Content>
    </Tabs.Root>
  );
}
