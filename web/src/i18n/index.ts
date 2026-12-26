import locales from "../../../resources/locales.json";
import { embedded } from "@/lib/embed";
import en from "./locales/en.json";
import ja from "./locales/ja-JP.json";
import ko from "./locales/ko-KR.json";
import ru from "./locales/ru-RU.json";
import zhCN from "./locales/zh-CN.json";
import zhTW from "./locales/zh-TW.json";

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

/** One text, or one per plural form chosen by `count`. */
type Message =
  | string
  | (Partial<Record<Intl.LDMLPluralRule, string>> & { other: string });
// Every key of any language, so a text missing from one of them fails the check.
type Key = keyof (typeof ja &
  typeof ko &
  typeof ru &
  typeof zhCN &
  typeof zhTW);
type English = "en-US" | "en-GB";
// Keys are the English text, so English only lists its plural forms.
const translations: Record<English, Partial<Record<Key, Message>>> &
  Record<Exclude<Locale, English>, Record<Key, Message>> = {
  "en-US": en,
  "en-GB": en,
  "zh-CN": zhCN,
  "zh-TW": zhTW,
  "ja-JP": ja,
  "ru-RU": ru,
  "ko-KR": ko,
};
const messages = new Map<string, Message>(Object.entries(translations[locale]));
const plurals = new Intl.PluralRules(locale);

/** Translates an English text and fills its {placeholders}. */
export function t(key: string, values: Record<string, string | number> = {}) {
  const message = messages.get(key) ?? key;
  const text =
    typeof message === "string"
      ? message
      : (message[plurals.select(Number(values.count))] ?? message.other);
  return text.replace(/\{(\w+)\}/g, (placeholder, name: string) => {
    const value = values[name] ?? placeholder;
    return typeof value === "number" ? value.toLocaleString(locale) : value;
  });
}
/** Writes "Label: value" with the punctuation of the language. */
export const labeled = (label: string, value: string | number) =>
  t("{label}: {value}", { label: t(label), value });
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
// Remaining balances round up so partial payments never understate what is left.
export const outstanding = (value: string, currency: string) =>
  amount(value, currency, {
    maximumFractionDigits: currencies.has(currency) ? 2 : 8,
    maximumSignificantDigits: 3,
    roundingPriority: "morePrecision",
    roundingMode: "ceil",
  });
export const money = (value: string | null) =>
  value == null
    ? "—"
    : new Intl.NumberFormat(locale, {
        style: "currency",
        currency: "USD",
      }).format(Number(value));
