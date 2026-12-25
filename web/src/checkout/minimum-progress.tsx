import { amount, t } from "@/i18n";
import type { Quote } from "@/lib/types";

export function MinimumProgress({
  quote,
  symbol,
}: {
  quote: Pick<Quote, "minimum" | "accumulated" | "remaining">;
  symbol: string;
}) {
  if (Number(quote.minimum) <= 0 || Number(quote.remaining) === 0) return null;
  const accumulating = Number(quote.accumulated) > 0;
  return (
    <div className="minimum-progress">
      <div className="pair">
        <span>{t("Minimum Deposit")}</span>
        <b>{amount(quote.minimum, symbol)}</b>
      </div>
      {accumulating && (
        <div className="pair" role="status">
          <span>{t("Accumulating")}</span>
          <b>{amount(quote.accumulated, symbol)}</b>
        </div>
      )}
    </div>
  );
}
