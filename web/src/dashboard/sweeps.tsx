import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Inbox, RefreshCw } from "lucide-react";
import { Tabs } from "radix-ui";
import { Address } from "@/components/address";
import { chainName, NetworkIcon } from "@/components/asset-icon";
import { LoadingRows } from "@/components/loading";
import { Choice } from "@/components/menu";
import { ScrollArea } from "@/components/scroll-area";
import { Button } from "@/components/ui/button";
import { date, labeled, t } from "@/i18n";
import { api } from "@/lib/api";
import { explain } from "@/lib/errors";
import type { Dashboard } from "@/lib/types";
import type { Act } from "./act";
import { assetLabel } from "./asset-label";
import { currencies } from "./exchange-rates";
import { SweepSettings } from "./settings/settings-form";
import { Wallets } from "./wallets";

type Props = {
  data: Dashboard;
  canWrite: boolean;
  act: Act;
};

// The server lists at most this many balances.
const LIMIT = 100;
const MAX_BATCH_SIZE = 64;
const DESTINATIONS_STALE_MS = 60_000;

function Destinations({
  networks,
  totalNetworks,
}: {
  networks: number[];
  totalNetworks: number;
}) {
  const queryClient = useQueryClient();
  const [selected, setSelected] = useState(networks[0]);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshError, setRefreshError] = useState<unknown>();
  const chain = networks.includes(selected) ? selected : networks[0];
  const { data, isPending, error } = useQuery({
    queryKey: ["destinations", chain],
    queryFn: () => api<string[]>("destinations", { chain }),
    enabled: chain !== undefined,
    staleTime: DESTINATIONS_STALE_MS,
    refetchInterval: DESTINATIONS_STALE_MS,
  });
  if (chain === undefined) return null;
  const hiddenCount = Math.max(0, totalNetworks - networks.length);

  async function refresh() {
    if (chain === undefined || refreshing) return;
    setRefreshing(true);
    setRefreshError(undefined);
    try {
      const fresh = await api<string[]>("destinations", {
        chain,
        refresh: true,
      });
      queryClient.setQueryData(["destinations", chain], fresh);
    } catch (e) {
      setRefreshError(e);
    } finally {
      setRefreshing(false);
    }
  }

  const displayError = refreshError ?? error;

  return (
    <section className="panel">
      <div className="pair">
        <div className="hw-head">
          <h3>{t("Hot Wallets")}</h3>
          {hiddenCount > 0 && (
            <span className="hw-pill">
              <span className="hw-dot" aria-hidden="true" />
              {t(
                networks.length === 1
                  ? "{count} active RPC"
                  : "{count} active RPCs",
                { count: networks.length },
              )}
            </span>
          )}
        </div>
        <div className="hw-controls">
          <Choice
            label="Network"
            value={chain}
            options={networks}
            format={chainName}
            icon={(id) => <NetworkIcon chain={id} />}
            onChange={(next) => {
              setRefreshError(undefined);
              setSelected(next);
            }}
          />
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={refreshing || isPending}
            aria-busy={refreshing}
            onClick={() => void refresh()}
          >
            <RefreshCw className={refreshing ? "spin" : undefined} />
            {t("Refresh")}
          </Button>
        </div>
      </div>
      {isPending && <LoadingRows rows={2} />}
      {displayError !== undefined && displayError !== null && (
        <p role="alert">{explain(displayError)}</p>
      )}
      {data?.map((wallet) => (
        <div className="pair" key={wallet}>
          <Address value={wallet} full />
        </div>
      ))}
      <div className="hw-foot">
        <span>{t("Cached for 60s")}</span>
        {hiddenCount > 0 && (
          <span>{t("Disabled RPC networks are hidden")}</span>
        )}
      </div>
    </section>
  );
}

type EnrichedBalance = Dashboard["balances"][number] & {
  chain: number | undefined;
  symbol: string;
  eligible: boolean;
};

function summarizeBatch(items: EnrichedBalance[]) {
  const byChain = new Map<number, EnrichedBalance[]>();
  for (const item of items) {
    if (item.chain === undefined) continue;
    const list = byChain.get(item.chain) ?? [];
    list.push(item);
    byChain.set(item.chain, list);
  }
  let txs = 0;
  const parts: string[] = [];
  for (const [chain, group] of byChain) {
    const chainTxs = Math.ceil(group.length / MAX_BATCH_SIZE);
    txs += chainTxs;
    const assets = new Set(group.map((g) => g.asset));
    const method =
      group.length === 1
        ? "sweep"
        : assets.size === 1
          ? "sweepAsset"
          : "batchSweep";
    parts.push(`${chainName(chain)}: ${group.length} (${method})`);
  }
  return { chains: byChain.size, txs, detail: parts.join(", ") };
}

function Pending({ data, canWrite, act }: Props) {
  const [sending, setSending] = useState<string>();
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [filterChain, setFilterChain] = useState<"all" | number>("all");
  const checkAllRef = useRef<HTMLInputElement>(null);

  const assetMap = useMemo(
    () => new Map(data.assets.map((asset) => [asset.id, asset])),
    [data.assets],
  );
  const activeSet = useMemo(
    () => new Set(data.active_networks),
    [data.active_networks],
  );

  const rows: EnrichedBalance[] = useMemo(
    () =>
      data.balances.map((b) => {
        const asset = assetMap.get(b.asset);
        const chain = asset?.chain;
        return {
          ...b,
          chain,
          symbol: asset?.symbol ?? b.asset,
          eligible: chain !== undefined && activeSet.has(chain),
        };
      }),
    [data.balances, assetMap, activeSet],
  );

  const chainGroups = useMemo(() => {
    const map = new Map<number, { count: number; active: boolean }>();
    for (const row of rows) {
      if (row.chain === undefined) continue;
      const prev = map.get(row.chain);
      map.set(row.chain, {
        count: (prev?.count ?? 0) + 1,
        active: row.eligible,
      });
    }
    return [...map.entries()];
  }, [rows]);

  const effectiveFilter =
    filterChain !== "all" && chainGroups.some(([c]) => c === filterChain)
      ? filterChain
      : "all";

  const visibleRows = useMemo(
    () =>
      effectiveFilter === "all"
        ? rows
        : rows.filter((r) => r.chain === effectiveFilter),
    [rows, effectiveFilter],
  );

  const eligibleIdSet = useMemo(
    () => new Set(rows.filter((r) => r.eligible).map((r) => r.id)),
    [rows],
  );
  const selectedSet = useMemo(
    () => new Set(selectedIds.filter((id) => eligibleIdSet.has(id))),
    [selectedIds, eligibleIdSet],
  );

  const eligibleVisible = useMemo(
    () => visibleRows.filter((r) => r.eligible),
    [visibleRows],
  );
  const allVisibleSelected =
    eligibleVisible.length > 0 &&
    eligibleVisible.every((r) => selectedSet.has(r.id));
  const someVisibleSelected = eligibleVisible.some((r) =>
    selectedSet.has(r.id),
  );

  useEffect(() => {
    if (checkAllRef.current) {
      checkAllRef.current.indeterminate =
        !allVisibleSelected && someVisibleSelected;
    }
  }, [allVisibleSelected, someVisibleSelected]);

  const chosen = useMemo(
    () => rows.filter((r) => selectedSet.has(r.id)),
    [rows, selectedSet],
  );
  const plan = useMemo(() => summarizeBatch(chosen), [chosen]);
  const allEligibleSelected =
    eligibleIdSet.size > 0 && selectedSet.size === eligibleIdSet.size;
  const busy = sending !== undefined;

  function toggleRow(id: string) {
    setSelectedIds((prev) => {
      const valid = prev.filter((item) => eligibleIdSet.has(item));
      return valid.includes(id)
        ? valid.filter((item) => item !== id)
        : [...valid, id];
    });
  }

  function toggleVisible() {
    setSelectedIds((prev) => {
      const next = new Set(prev.filter((item) => eligibleIdSet.has(item)));
      if (allVisibleSelected) {
        for (const row of eligibleVisible) next.delete(row.id);
      } else {
        for (const row of eligibleVisible) next.add(row.id);
      }
      return [...next];
    });
  }

  function selectAllEligible() {
    setSelectedIds([...eligibleIdSet]);
  }

  async function sweepOne(id: string) {
    setSending(id);
    try {
      await act("sweep", { id });
      setSelectedIds((prev) => prev.filter((item) => item !== id));
    } finally {
      setSending(undefined);
    }
  }

  async function sweepSelected() {
    const ids = chosen.map((r) => r.id);
    if (!ids.length) return;
    setSending("batch");
    try {
      await act("sweep", { ids });
      setSelectedIds([]);
    } finally {
      setSending(undefined);
    }
  }

  return (
    <>
      <Destinations
        networks={data.active_networks}
        totalNetworks={data.networks.length}
      />

      {rows.length > 0 && (
        <div className="sweep-toolbar">
          <div className="sweep-chips" role="group" aria-label={t("Network")}>
            <button
              type="button"
              className="sweep-chip"
              aria-pressed={effectiveFilter === "all"}
              onClick={() => setFilterChain("all")}
            >
              <span>{t("All")}</span>
              <span className="sweep-chip-count">{rows.length}</span>
            </button>
            {chainGroups.map(([chain, info]) => (
              <button
                type="button"
                key={chain}
                className="sweep-chip"
                aria-pressed={effectiveFilter === chain}
                onClick={() => setFilterChain(chain)}
              >
                <NetworkIcon chain={chain} />
                <span>
                  {info.active
                    ? chainName(chain)
                    : `${chainName(chain)} (${t("RPC Off")})`}
                </span>
                <span className="sweep-chip-count">{info.count}</span>
              </button>
            ))}
          </div>
          {canWrite && eligibleIdSet.size > 0 && !allEligibleSelected && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={busy}
              onClick={selectAllEligible}
            >
              {t("Select All")}
            </Button>
          )}
        </div>
      )}

      {canWrite && rows.length > 0 && (
        <div
          className={
            chosen.length > 0 ? "sweep-batch-bar active" : "sweep-batch-bar"
          }
        >
          <div className="sweep-batch-info">
            {chosen.length > 0 ? (
              <>
                <span className="sweep-batch-title">
                  {t(
                    plan.txs === 1
                      ? plan.chains === 1
                        ? "{count} selected ({txs} batch tx on {networks} network)"
                        : "{count} selected ({txs} batch tx across {networks} networks)"
                      : plan.chains === 1
                        ? "{count} selected ({txs} batch txs on {networks} network)"
                        : "{count} selected ({txs} batch txs across {networks} networks)",
                    {
                      count: chosen.length,
                      txs: plan.txs,
                      networks: plan.chains,
                    },
                  )}
                </span>
                <span className="sweep-batch-sub">{plan.detail}</span>
              </>
            ) : (
              <>
                <span className="sweep-batch-title">
                  {t("Select Balances to Batch Sweep")}
                </span>
                <span className="sweep-batch-sub">
                  {t("Same-network balances combine into one contract call.")}
                </span>
              </>
            )}
          </div>
          <div className="sweep-batch-actions">
            {chosen.length > 0 && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={busy}
                onClick={() => setSelectedIds([])}
              >
                {t("Clear")}
              </Button>
            )}
            <Button
              type="button"
              size="sm"
              disabled={busy || chosen.length === 0}
              aria-busy={sending === "batch"}
              onClick={() => void sweepSelected()}
            >
              {sending === "batch"
                ? t("Sweeping")
                : chosen.length > 0
                  ? `${t("Sweep")} (${chosen.length})`
                  : t("Sweep")}
            </Button>
          </div>
        </div>
      )}

      <ScrollArea label={t("Sweeps")} className="table-shell stacked">
        <table>
          <thead>
            <tr>
              {canWrite && (
                <th className="sweep-cb-cell">
                  <input
                    ref={checkAllRef}
                    type="checkbox"
                    checked={allVisibleSelected}
                    disabled={busy || eligibleVisible.length === 0}
                    aria-label={t("Select All Visible Balances")}
                    onChange={toggleVisible}
                  />
                </th>
              )}
              <th>{t("Address")}</th>
              <th>{t("Asset")}</th>
              <th>{t("Balance")}</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {visibleRows.map((b) => {
              const checked = selectedSet.has(b.id);
              return (
                <tr
                  key={b.id}
                  className={
                    !b.eligible
                      ? "sweep-row-disabled"
                      : checked
                        ? "sweep-row-selected"
                        : undefined
                  }
                >
                  {canWrite && (
                    <td className="sweep-cb-cell">
                      <input
                        type="checkbox"
                        checked={checked}
                        disabled={busy || !b.eligible}
                        aria-label={t("Select balance for {address}", {
                          address: b.address,
                        })}
                        onChange={() => toggleRow(b.id)}
                      />
                    </td>
                  )}
                  <td>
                    <Address value={b.address} />
                  </td>
                  <td data-label={t("Asset")}>{assetLabel(data, b.asset)}</td>
                  <td data-label={t("Balance")}>
                    {b.balance}
                    {b.sweep_retry_at && (
                      <small className="block">
                        {labeled("Next Retry", date(b.sweep_retry_at))}
                      </small>
                    )}
                  </td>
                  <td>
                    {!b.eligible ? (
                      <span className="badge" data-status="stale">
                        {t("RPC Off")}
                      </span>
                    ) : (
                      canWrite && (
                        <Button
                          variant="outline"
                          disabled={busy}
                          aria-busy={sending === b.id}
                          onClick={() => void sweepOne(b.id)}
                        >
                          {t(sending === b.id ? "Sweeping" : "Sweep")}
                        </Button>
                      )
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {!visibleRows.length && (
          <div className="empty">
            <Inbox />
            {t("Nothing to Sweep")}
          </div>
        )}
      </ScrollArea>
      {data.balances.length >= LIMIT && (
        <p className="footnote">
          {t("Only the first 100 balances are shown. Sweep some to see more.")}
        </p>
      )}
    </>
  );
}

export function Sweeps({
  canRead,
  canSettings,
  tab,
  setTab,
  ...props
}: Props & {
  canRead: boolean;
  canSettings: boolean;
  tab: string;
  setTab: (tab: string) => void;
}) {
  if (!canSettings) return <Pending {...props} />;
  const shared = props.data.applications.length > 1 && (
    <p className="footnote">{t("Shared by all applications.")}</p>
  );
  const activeTab = !canRead && tab === "pending" ? "fees" : tab;
  return (
    <Tabs.Root value={activeTab} onValueChange={setTab}>
      <Tabs.List
        className="segments mb-5 w-fit max-w-full flex-wrap"
        aria-label={t("Sweeps")}
      >
        {canRead && (
          <Tabs.Trigger value="pending">{t("Pending Sweep")}</Tabs.Trigger>
        )}
        <Tabs.Trigger value="fees">{t("Fee Wallets")}</Tabs.Trigger>
        <Tabs.Trigger value="policy">{t("Settings")}</Tabs.Trigger>
      </Tabs.List>
      {canRead && (
        <Tabs.Content value="pending">
          <Pending {...props} />
        </Tabs.Content>
      )}
      <Tabs.Content value="fees">
        {shared}
        <Wallets />
      </Tabs.Content>
      <Tabs.Content value="policy" className="settings">
        {shared}
        <SweepSettings
          key={JSON.stringify(props.data.config)}
          config={props.data.config}
          currencies={currencies(props.data)}
          save={(d) => props.act("sweep-settings", d)}
        />
      </Tabs.Content>
    </Tabs.Root>
  );
}
