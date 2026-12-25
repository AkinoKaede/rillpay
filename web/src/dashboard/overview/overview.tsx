import { useState } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { ArrowUpRight, ChevronRight, TriangleAlert, X } from "lucide-react";
import { chainName } from "@/components/asset-icon";
import { Choice } from "@/components/menu";
import { Button } from "@/components/ui/button";
import { LoadingOverview } from "@/components/loading";
import { amount, date, locale, money, t } from "@/i18n";
import { api } from "@/lib/api";
import { shorten } from "@/lib/clipboard";
import { explain } from "@/lib/errors";
import type { DetailFilter } from "@/lib/use-route";
import { Wallets } from "../wallets";
import { ReceiptsChart } from "./charts";
import { NetworkHealth } from "./network-health";
import { OrderStatistics } from "./order-statistics";
import { PeriodPicker } from "./period-picker";
import { RecentOrders } from "./recent-orders";
import type { Stats, Summary } from "./types";
import { usePeriod } from "./use-period";

/** Opens a page, optionally with its list filtered. */
export type Go = (page: string, filter?: DetailFilter) => void;

function delta(current: number, previous: number) {
  if (!previous) return t("No Previous Data");
  const change = (current / previous - 1).toLocaleString(locale, {
    style: "percent",
    maximumFractionDigits: 1,
    signDisplay: "exceptZero",
  });
  return change + " " + t("vs Previous Period");
}
function percent(stats: Stats) {
  return stats.orders ? stats.paid / stats.orders : 0;
}
export function Overview({
  applicationId,
  owner,
  openFees,
  openNetwork,
  go,
}: {
  applicationId: string;
  owner: boolean;
  openFees: () => void;
  openNetwork: (chain?: number) => void;
  go: Go;
}) {
  const choice = usePeriod();
  const { valid, period, hourly } = choice;
  const [group, setGroup] = useState("Asset");
  const [focus, setFocus] = useState("");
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
          <div className="empty">
            <span role="alert">{explain(query.error)}</span>
            <Button onClick={() => query.refetch()}>{t("Retry")}</Button>
          </div>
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
      note: t("Addresses") + ": " + pending.addresses,
      click: () => go("Sweeps"),
    },
  ];
  return (
    <>
      {tools}
      {data.review > 0 && (
        <button
          className="notice attention"
          onClick={() => go("Payments", { ...period, status: "review" })}
        >
          <TriangleAlert size={18} />
          <b>
            {t("Payments to Review")}: {data.review.toLocaleString(locale)}
          </b>
          <ChevronRight size={16} />
        </button>
      )}
      {owner && data.failed_webhooks > 0 && (
        <button
          className="notice attention"
          onClick={() => go("Webhook Deliveries", { status: "dead" })}
        >
          <TriangleAlert size={18} />
          <b>
            {t("Undelivered Webhooks")}:{" "}
            {data.failed_webhooks.toLocaleString(locale)}
          </b>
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
          {t("Not Included in USD Totals")}: {current.missing + pending.missing}
        </p>
      )}
      {pending.priced_at && (
        <p className="footnote">
          {t("USD Rates Updated")}: {date(pending.priced_at)}
        </p>
      )}
      <div className="board">
        <div className="panel widget">
          <div className="pair">
            <h3>{t("Receipts")} (USD)</h3>
            {focus && (
              <Button variant="ghost" size="sm" onClick={() => setFocus("")}>
                {label(focus)}
                <X aria-label={t("Clear Filter")} />
              </Button>
            )}
          </div>
          <ReceiptsChart series={series} />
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
          <div className="distribution">
            {!data.distribution.length && <p>{t("No Payments Yet")}</p>}
            {data.distribution.map((r) => (
              <button
                className="breakdown"
                aria-pressed={focus === r.label}
                key={r.label}
                onClick={() => setFocus(focus === r.label ? "" : r.label)}
              >
                <span className="pair">
                  <span title={r.label}>{label(r.label)}</span>
                  <b>{money(r.usd)}</b>
                </span>
                <progress
                  aria-hidden="true"
                  max={Number(current.volume) || 1}
                  value={Number(r.usd)}
                />
                <small className="pair">
                  <span>
                    {t("Payments")}: {r.transfers}
                  </span>
                  {r.amount &&
                    (group === "Asset"
                      ? amount(r.amount, r.label.split("-").slice(1).join("-"))
                      : r.amount)}
                </small>
              </button>
            ))}
          </div>
        </div>
        <RecentOrders orders={data.recent} period={period} go={go} />
        <div className="side">
          <OrderStatistics {...{ data, series, go }} />
          <NetworkHealth
            networks={data.networks}
            open={owner ? openNetwork : undefined}
          />
          {owner && <Wallets open={openFees} />}
        </div>
      </div>
    </>
  );
}
