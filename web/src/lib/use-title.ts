import { useEffect } from "react";

const BRAND = "RillPay";

export function formatTitle(
  parts: (string | false | null | undefined)[],
  branded = true,
) {
  const seen = new Set<string>(branded ? [BRAND.toLowerCase()] : []);
  const segments: string[] = [];
  for (const part of parts) {
    const trimmed = part ? part.trim() : "";
    if (!trimmed) continue;
    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    segments.push(trimmed);
  }
  if (branded || !segments.length) segments.push(BRAND);
  return segments.join(" - ");
}

export function useTitle(
  parts: (string | false | null | undefined)[],
  branded = true,
) {
  const title = formatTitle(parts, branded);
  useEffect(() => {
    document.title = title;
  }, [title]);
  useEffect(
    () => () => {
      document.title = BRAND;
    },
    [],
  );
}
