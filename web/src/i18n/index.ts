import locales from "../../../resources/locales.json";
import { embedded } from "@/lib/embed";
import { rows } from "./translations";
export const languages = locales;
export type Locale = keyof typeof locales;
const saved = embedded
  ? new URLSearchParams(location.search).get("lang") || navigator.language
  : localStorage.getItem("language") || navigator.language;
export const locale: Locale = (
  saved in locales
    ? saved
    : Object.keys(locales).find(
        (k) => k.split("-")[0] === saved.split("-")[0],
      ) || "en-US"
) as Locale;
document.documentElement.lang = locale;
const column = Math.max(0, Object.keys(locales).indexOf(locale) - 1);
const messages = new Map(
  rows.map((entry) => {
    const parts = entry.split("|");
    return [parts[0], parts[column]];
  }),
);
export const t = (label: string) => messages.get(label) || label;
export const msg = locales[locale].messages;
export const date = (value: string) =>
  new Date(value).toLocaleString(locale, {
    dateStyle: "medium",
    timeStyle: "short",
  });

const currencies = new Set(Intl.supportedValuesOf("currency"));
// Exact amount without padding zeros. Fiat keeps two decimals when it has any.
export function amount(
  value: string,
  currency: string,
  options: Intl.NumberFormatOptions = { maximumFractionDigits: 60 },
) {
  const fraction = value.split(".")[1]?.replace(/0+$/, "");
  const digits = fraction && currencies.has(currency) ? 2 : 0;
  return (
    new Intl.NumberFormat(locale, {
      minimumFractionDigits: digits,
      ...options,
    }).format(value as `${number}`) +
    " " +
    currency
  );
}
// Converted totals can have endless decimals. Cut them, never round up to more
// than arrived, and keep three digits of very small amounts.
export const received = (
  value: string,
  currency: string,
  precision?: number | null,
) =>
  amount(value, currency, {
    maximumFractionDigits: Math.max(
      precision ?? 0,
      currencies.has(currency) ? 2 : 8,
    ),
    maximumSignificantDigits: 3,
    roundingPriority: "morePrecision",
    roundingMode: "trunc",
  });
export const money = (value: string | null) =>
  value == null
    ? "—"
    : new Intl.NumberFormat(locale, {
        style: "currency",
        currency: "USD",
      }).format(Number(value));
