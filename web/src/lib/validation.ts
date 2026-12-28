export const DECIMAL_PATTERN = String.raw`\s*[0-9]+([.,][0-9]+)?\s*`;
export const CURRENCY_PATTERN = String.raw`\s*(?:[A-Za-z0-9]{1,12}|[Uu][Ss][Dd][Cc][.][Ee])\s*`;
export const CONTRACT_PATTERN = String.raw`\s*0x[0-9a-fA-F]{40}\s*`;
export const USERNAME_PATTERN = String.raw`\s*[a-zA-Z0-9@._\-]{1,64}\s*`;
export const TOTP_PATTERN = String.raw`\s*[0-9]{6}\s*`;
export const NON_BLANK_PATTERN = String.raw`.*\S.*`;

export function normalizeDecimal(value: string) {
  return value.trim().replace(",", ".");
}

export function normalizeCode(value: string) {
  const trimmed = value.trim();
  if (/^usdc\.e$/i.test(trimmed)) return "USDC.e";
  if (/^cbbtc$/i.test(trimmed)) return "cbBTC";
  return trimmed.toUpperCase();
}
