import { useEffect, useState } from "react";

function day(delta: number) {
  const d = new Date();
  d.setDate(d.getDate() + delta);
  return [
    d.getFullYear(),
    String(d.getMonth() + 1).padStart(2, "0"),
    String(d.getDate()).padStart(2, "0"),
  ].join("-");
}
// Leaving for a detail page and coming back keeps the chosen period.
const storageKey = "rillpay.period";
type Period = { range: string; from: string; to: string };
function savedPeriod(): Period {
  try {
    const saved = JSON.parse(
      sessionStorage.getItem(storageKey) ?? "",
    ) as Partial<Period>;
    const { range, from, to } = saved;
    if (range && from && to) return { range, from, to };
  } catch {
    // Nothing usable was stored.
  }
  return { range: "7 Days", from: day(-6), to: day(0) };
}

export function usePeriod() {
  const [chosen, setChosen] = useState(savedPeriod);
  useEffect(() => {
    sessionStorage.setItem(storageKey, JSON.stringify(chosen));
  }, [chosen]);
  const { range, from, to } = chosen;
  const custom = range === "Custom";
  const start = new Date(
    (custom
      ? from
      : day(range === "Today" ? 0 : range === "7 Days" ? -6 : -29)) +
      "T00:00:00",
  );
  const end = new Date((custom ? to : day(0)) + "T00:00:00");
  end.setDate(end.getDate() + 1);
  const valid =
    start < end && end.getTime() - start.getTime() <= 367 * 86400000;
  const period: Record<string, string> = valid
    ? { start: start.toISOString(), end: end.toISOString() }
    : {};
  return {
    ...chosen,
    valid,
    period,
    /** Short enough to label the chart by hour. */
    hourly: start.getTime() + 25 * 3600000 >= end.getTime(),
    change: (next: Partial<Period>) => setChosen({ ...chosen, ...next }),
  };
}
