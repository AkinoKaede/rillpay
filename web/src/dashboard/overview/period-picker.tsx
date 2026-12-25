import { labeled, locale, t } from "@/i18n";
import type { usePeriod } from "./use-period";

export function PeriodPicker({
  choice: { range, from, to, change },
  updated,
}: {
  choice: ReturnType<typeof usePeriod>;
  /** When the figures were last read, or 0 while the first read runs. */
  updated: number;
}) {
  return (
    <div className="toolbar">
      <div className="segments">
        {["Today", "7 Days", "30 Days", "Custom"].map((v) => (
          <button
            key={v}
            aria-pressed={v === range}
            onClick={() => change({ range: v })}
          >
            {t(v)}
          </button>
        ))}
      </div>
      {range === "Custom" && (
        <>
          <input
            type="date"
            aria-label={t("Start")}
            value={from}
            onChange={(e) => change({ from: e.target.value })}
          />
          <input
            type="date"
            aria-label={t("End")}
            value={to}
            onChange={(e) => change({ to: e.target.value })}
          />
        </>
      )}
      {updated > 0 && (
        <small className="ms-auto">
          {labeled(
            "Updated",
            new Date(updated).toLocaleTimeString(locale, {
              timeStyle: "medium",
            }),
          )}
        </small>
      )}
    </div>
  );
}
