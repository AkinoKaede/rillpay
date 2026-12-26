import { locale, t } from "@/i18n";
import { listStatus } from "./list-status";

export function StatusTabs({
  page,
  status,
  counts,
  onChange,
}: {
  page: string;
  status?: string;
  counts?: Record<string, number>;
  onChange: (status: string | undefined) => void;
}) {
  const statuses = listStatus[page];
  if (!statuses) return null;

  const tabs: { value?: string; label: string; countKey: string }[] = [
    { value: undefined, label: t("All"), countKey: "all" },
    ...Object.entries(statuses).map(([key, label]) => ({
      value: key,
      label: t(label),
      countKey: key,
    })),
  ];

  return (
    <div className="status-tabs" role="tablist" aria-label={t("Status")}>
      {tabs.map((tab) => {
        const active = status === tab.value;
        const count = counts?.[tab.countKey];
        const attention =
          count !== undefined &&
          count > 0 &&
          (tab.countKey === "attention" || tab.countKey === "review");
        return (
          <button
            key={tab.countKey}
            type="button"
            role="tab"
            aria-selected={active}
            data-attention={attention ? "true" : undefined}
            onClick={() => {
              if (!active) onChange(tab.value);
            }}
          >
            <span>{tab.label}</span>
            {count !== undefined && (
              <span className="tab-count">{count.toLocaleString(locale)}</span>
            )}
          </button>
        );
      })}
    </div>
  );
}
