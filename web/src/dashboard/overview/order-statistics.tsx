import { useState } from "react";
import { ArrowUpRight } from "lucide-react";
import { locale, t } from "@/i18n";
import { OrdersChart, OrdersTable, type Point } from "./charts";
import type { Summary } from "./types";
import type { Go } from "./overview";

function duration(seconds: number | null) {
  if (seconds == null) return "—";
  const [value, unit] =
    seconds < 90
      ? [seconds, "second"]
      : seconds < 5400
        ? [seconds / 60, "minute"]
        : [seconds / 3600, "hour"];
  return value.toLocaleString(locale, {
    style: "unit",
    unit,
    unitDisplay: "short",
    maximumFractionDigits: 1,
  });
}

export function OrderStatistics({
  data,
  series,
  go,
}: {
  data: Summary;
  series: Point[];
  go: Go;
}) {
  const { current } = data;
  const [view, setView] = useState<"chart" | "table">("chart");
  return (
    <div className="panel widget">
      <div className="pair">
        <h3>{t("Orders")}</h3>
        <div className="actions">
          <small className="legend">
            <span>{t("Orders")}</span>
            <span data-series="paid">{t("Paid")}</span>
          </small>
          <div className="view-toggle" role="group" aria-label={t("View")}>
            <button
              type="button"
              aria-pressed={view === "chart"}
              onClick={() => setView("chart")}
            >
              {t("Chart")}
            </button>
            <button
              type="button"
              aria-pressed={view === "table"}
              onClick={() => setView("table")}
            >
              {t("Table")}
            </button>
          </div>
        </div>
      </div>
      {view === "chart" ? (
        <OrdersChart series={series} />
      ) : (
        <OrdersTable series={series} />
      )}
      <div className="pair">
        {t("Active Addresses")}
        <b>{current.active}</b>
      </div>
      <div className="pair">
        {t("Avg. Payment Time")}
        <b>{duration(current.seconds)}</b>
      </div>
      <button
        className="pair"
        onClick={() => go("Deposits", { status: "accumulating" })}
      >
        {t("Pending Credit")}
        <b className="link">
          {data.accumulating}
          <ArrowUpRight size={14} />
        </b>
      </button>
    </div>
  );
}
