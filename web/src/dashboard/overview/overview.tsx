import { useState } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { ArrowUpRight, ChevronRight, TriangleAlert, X } from "lucide-react";
import { chainName, Icon, NetworkIcon } from "@/components/asset-icon";
import { ErrorState } from "@/components/error-state";
import { Choice } from "@/components/menu";
import { Button } from "@/components/ui/button";
import { LoadingOverview } from "@/components/loading";
import { amount, date, labeled, locale, money, t } from "@/i18n";
import { api } from "@/lib/api";
import { shorten } from "@/lib/clipboard";
import type { DetailFilter } from "@/lib/use-route";
import { Wallets } from "../wallets";
import { ReceiptsChart, ReceiptsTable } from "./charts";
import { NetworkHealth } from "./network-health";
import { OrderStatistics } from "./order-statistics";
import { PeriodPicker } from "./period-picker";
import { RecentOrders } from "./recent-orders";
import type { Stats, Summary } from "./types";
import { usePeriod } from "./use-period";

/** Opens a page, optionally with its list filtered. */
export type Go = (page: string, filter?: DetailFilter) => void;

// CVD-validated categorical sequence from tailwind.css (assigned in fixed order).
const VIZ_COLORS = [
  "var(--viz-1)",
  "var(--viz-2)",
  "var(--viz-3)",
  "var(--viz-4)",
  "var(--viz-5)",
  "var(--viz-6)",
  "var(--viz-7)",
  "var(--viz-8)",
];

function delta(current: number, previous: number) {
  if (!previous) return t("No Previous Data");
  const change = (current / previous - 1).toLocaleString(locale, {
    style: "percent",
    maximumFractionDigits: 1,
    signDisplay: "exceptZero",
  });
  return t("{change} vs previous period", { change });
}
function percent(stats: Stats) {
  return stats.orders ? stats.paid / stats.orders : 0;
}
function breakdownIcon(group: string, raw: string) {
  if (group === "Network") {
    const chain = Number(raw);
    return Number.isFinite(chain) ? <NetworkIcon chain={chain} /> : null;
  }
  if (group === "Asset") {
    const [chainRaw, ...rest] = raw.split("-");
    const chain = Number(chainRaw);
    const symbol = rest.join("-");
    if (symbol && Number.isFinite(chain)) {
      return <Icon asset={{ symbol, chain }} />;
    }
  }
  return null;
}

export function Overview({
  applicationId,
  canWebhooks,
  canNetworks,
  canSweepSettings,
  openFees,
  openNetwork,
  openWebhooks,
  go,
}: {
  applicationId: string;
  canWebhooks: boolean;
  canNetworks: boolean;
  canSweepSettings: boolean;
  openFees: () => void;
  openNetwork: (chain?: number) => void;
  openWebhooks: () => void;
  go: Go;
}) {
  const choice = usePeriod();
  const { valid, period, hourly } = choice;
  const [group, setGroup] = useState("Asset");
  const [focus, setFocus] = useState("");
  const [receiptsView, setReceiptsView] = useState<"chart" | "table">("chart");
  const query = useQuery({
    queryKey: ["overview", applicationId, "dashboard", period, group],
    queryFn: () =>
      api<Summary>("dashboard", {
        application_id: applicationId,
        ...period,
        timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
        group: group.toLowerCase(),
      }),
    enabled: valid,
    placeholderData: keepPreviousData,
    refetchInterval: 30000,
  });
  const data = query.data;
  const label = (id: string) =>
    group === "Network"
      ? chainName(Number(id))
      : group === "Address"
        ? shorten(id)
        : `${id.split("-").slice(1).join("-")} (${chainName(Number(id.split("-")[0]))})`;
  const tools = <PeriodPicker choice={choice} updated={query.dataUpdatedAt} />;
  if (!valid || !data)
    return (
      <>
        {tools}
        {valid && !query.error ? (
          <LoadingOverview />
        ) : valid ? (
          <ErrorState error={query.error} retry={() => query.refetch()} />
        ) : (
          <p role="status">{t("Invalid Range")}</p>
        )}
      </>
    );
  const { current, previous, pending } = data;
  const series = data.series.map((point) => ({
    ...point,
    amount: Number(focus ? (point.groups?.[focus] ?? 0) : point.volume),
    tick:
      point.bucket.slice(5, 10) +
      (data.series.length <= 25 && hourly
        ? " " + point.bucket.slice(11, 16)
        : ""),
  }));
  const totalVolume = Number(current.volume) || 0;
  const cards = [
    {
      title: "Received",
      value: money(current.volume),
      note: delta(Number(current.volume), Number(previous.volume)),
      click: () => go("Payments", { ...period, status: "confirmed" }),
    },
    {
      title: "Orders",
      value: current.orders.toLocaleString(locale),
      note: delta(current.orders, previous.orders),
      click: () => go("Orders", period),
    },
    {
      title: "Success Rate",
      value: current.orders
        ? percent(current).toLocaleString(locale, {
            style: "percent",
            maximumFractionDigits: 2,
          })
        : "—",
      note: current.paid + " / " + current.orders,
      click: () => go("Orders", { ...period, status: "paid" }),
    },
    {
      title: "Pending Sweep",
      value: money(pending.usd),
      note: t("{count} addresses", { count: pending.addresses }),
      click: () => go("Sweeps"),
    },
  ];
  return (
    <>
      {tools}
      {data.review > 0 && (
        <button
          className="notice attention"
          onClick={() => go("Payments", { ...period, status: "attention" })}
        >
          <TriangleAlert size={18} />
          <b>{t("{count} payments to review", { count: data.review })}</b>
          <ChevronRight size={16} />
        </button>
      )}
      {canWebhooks && data.failed_webhooks > 0 && (
        <button className="notice attention" onClick={openWebhooks}>
          <TriangleAlert size={18} />
          <b>{labeled("Undelivered Webhooks", data.failed_webhooks)}</b>
          <ChevronRight size={16} />
        </button>
      )}
      <div className="metrics">
        {cards.map((c) => (
          <button className="panel" key={c.title} onClick={c.click}>
            <span className="pair">
              {t(c.title)}
              <ArrowUpRight size={15} />
            </span>
            <strong>{c.value}</strong>
            <small>{c.note}</small>
          </button>
        ))}
      </div>
      {current.missing + pending.missing > 0 && (
        <p className="footnote">
          {labeled(
            "Not Included in USD Totals",
            current.missing + pending.missing,
          )}
        </p>
      )}
      {pending.priced_at && (
        <p className="footnote">
          {labeled("USD Rates Updated", date(pending.priced_at))}
        </p>
      )}
      <div className="board">
        <div className="panel widget">
          <div className="pair">
            <h3>{t("Receipts (USD)")}</h3>
            <div className="actions">
              {focus && (
                <Button variant="ghost" size="sm" onClick={() => setFocus("")}>
                  {label(focus)}
                  <X aria-label={t("Clear Filter")} />
                </Button>
              )}
              <div className="view-toggle" role="group" aria-label={t("View")}>
                <button
                  type="button"
                  aria-pressed={receiptsView === "chart"}
                  onClick={() => setReceiptsView("chart")}
                >
                  {t("Chart")}
                </button>
                <button
                  type="button"
                  aria-pressed={receiptsView === "table"}
                  onClick={() => setReceiptsView("table")}
                >
                  {t("Table")}
                </button>
              </div>
            </div>
          </div>
          {receiptsView === "chart" ? (
            <ReceiptsChart series={series} />
          ) : (
            <ReceiptsTable series={series} />
          )}
        </div>
        <div className="panel widget">
          <div className="pair">
            <h3>{t("Distribution")}</h3>
            <Choice
              label="Group By"
              value={group}
              options={["Asset", "Network", "Address"]}
              onChange={(v) => {
                setGroup(v);
                setFocus("");
              }}
            />
          </div>
          {data.distribution.length > 0 && totalVolume > 0 && (
            <div className="segmented-bar" aria-hidden="true">
              {data.distribution.slice(0, VIZ_COLORS.length).map((r, i) => {
                const share = (Number(r.usd) / totalVolume) * 100;
                if (share <= 0) return null;
                return (
                  <button
                    key={r.label}
                    type="button"
                    tabIndex={-1}
                    title={`${label(r.label)}: ${money(r.usd)}`}
                    data-dimmed={
                      focus && focus !== r.label ? "true" : undefined
                    }
                    style={{
                      width: `${Math.max(share, 1.5)}%`,
                      background: VIZ_COLORS[i],
                    }}
                    onClick={() => setFocus(focus === r.label ? "" : r.label)}
                  />
                );
              })}
            </div>
          )}
          <div className="distribution">
            {!data.distribution.length && <p>{t("No Payments Yet")}</p>}
            {data.distribution.map((r, i) => {
              const color = VIZ_COLORS[i] ?? "var(--color-muted-foreground)";
              const share =
                totalVolume > 0
                  ? (Number(r.usd) / totalVolume).toLocaleString(locale, {
                      style: "percent",
                      maximumFractionDigits: 1,
                    })
                  : null;
              return (
                <button
                  className="breakdown"
                  aria-pressed={focus === r.label}
                  key={r.label}
                  onClick={() => setFocus(focus === r.label ? "" : r.label)}
                >
                  <span className="breakdown-head">
                    <span
                      className="breakdown-swatch"
                      style={{ background: color }}
                      aria-hidden="true"
                    />
                    {breakdownIcon(group, r.label)}
                    <span className="breakdown-label" title={r.label}>
                      {label(r.label)}
                    </span>
                    <span className="breakdown-meta">
                      {share && <small>{share}</small>}
                      <b>{money(r.usd)}</b>
                    </span>
                  </span>
                  <small className="pair breakdown-sub">
                    <span>{t("{count} payments", { count: r.transfers })}</span>
                    {r.amount &&
                      (group === "Asset"
                        ? amount(
                            r.amount,
                            r.label.split("-").slice(1).join("-"),
                          )
                        : r.amount)}
                  </small>
                </button>
              );
            })}
          </div>
        </div>
        <RecentOrders orders={data.recent} period={period} go={go} />
        <div className="side">
          <OrderStatistics {...{ data, series, go }} />
          <NetworkHealth
            networks={data.networks}
            open={canNetworks ? openNetwork : undefined}
          />
          {canSweepSettings && <Wallets open={openFees} />}
        </div>
      </div>
    </>
  );
}
