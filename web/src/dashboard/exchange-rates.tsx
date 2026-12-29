import { LockKeyhole, Trash2 } from "lucide-react";
import { TokenIcon } from "@/components/asset-icon";
import { Button } from "@/components/ui/button";
import { Choice } from "@/components/menu";
import { Badge, Table } from "@/components/table";
import { date, labeled, locale, t } from "@/i18n";
import type { Dashboard } from "@/lib/types";

export function currencies(
  data: Pick<Dashboard, "rates" | "market" | "config">,
) {
  return Array.from(
    new Set(
      [
        "USD",
        "EUR",
        "CNY",
        "GBP",
        "JPY",
        "TWD",
        "KRW",
        "RUB",
        data.config.sweep_currency,
        ...data.rates.map((r) => r.fiat),
        ...data.market.map((r) => r.fiat),
      ].filter(Boolean),
    ),
  );
}

type Props = {
  data: Dashboard;
  owner: boolean;
  fiat: string;
  setFiat: (fiat: string) => void;
  act: (op: string, payload: Record<string, unknown>) => Promise<void>;
  show: (label: string) => void;
  setResult: (value: Record<string, string>) => void;
};

export function ExchangeRates({
  data,
  owner,
  fiat,
  setFiat,
  act,
  show,
  setResult,
}: Props) {
  const { mode, ttl } = data.config;
  const automatic = mode === "auto";
  const market = data.market.find((m) => m.fiat === fiat);
  const fixed = new Map(
    data.rates.filter((r) => r.fiat === fiat).map((r) => [r.coin, r.rate]),
  );
  const coins = new Set(fixed.keys());
  if (automatic) {
    for (const asset of data.assets) {
      if (asset.connected && asset.symbol !== fiat) coins.add(asset.symbol);
    }
  }

  return (
    <>
      <div className="panel">
        <div className="pair flex-wrap">
          <div className="actions">
            {t("Mode")}
            {owner ? (
              <Choice
                value={automatic ? "Automatic" : "Fixed"}
                options={["Fixed", "Automatic"]}
                onChange={(v) => {
                  // Automatic can only add rates; Fixed can leave assets without one.
                  if (v === "Automatic")
                    return void act("mode", { mode: "auto", ttl });
                  setResult({ ttl: String(ttl) });
                  show("Switch to Fixed Rates");
                }}
              />
            ) : (
              t(automatic ? "Automatic" : "Fixed")
            )}
          </div>
          <div className="actions">
            {t("Currency")}
            <Choice
              label="Currency"
              value={fiat}
              options={currencies(data)}
              onChange={setFiat}
            />
          </div>
        </div>
        {automatic && (
          <div className="pair flex-wrap">
            <small>{t("Fixed pairs take priority over market rates.")}</small>
            <small className="flex flex-wrap gap-x-4">
              {market && (
                <span>
                  {date(market.updated)} {market.stale && t("Stale")}
                </span>
              )}
              <span>
                {labeled(
                  "Cache TTL",
                  Number(ttl).toLocaleString(locale, {
                    style: "unit",
                    unit: "second",
                    unitDisplay: "narrow",
                  }),
                )}
              </span>
            </small>
          </div>
        )}
      </div>
      <Table
        label="Exchange Rates"
        headers={["Asset", "Rate", "Source", ""]}
        empty={!coins.size}
        emptyText="No Rates Yet"
      >
        {Array.from(coins).map((coin) => {
          const configured = fixed.get(coin);
          const rate = configured ?? market?.prices?.[coin];
          const pair = { fiat, coin, mode };
          const restore = automatic ? "Use Market Rate" : "Remove Rate";
          return (
            <tr key={coin}>
              <td className="font-medium">
                <span className="token-cell">
                  <TokenIcon symbol={coin} />
                  {coin}
                </span>
              </td>
              <td className="tabular-nums">
                {rate ? `1 ${fiat} = ${rate} ${coin}` : "—"}
              </td>
              <td>
                <Badge status={configured ? "fixed" : "automatic"} />
              </td>
              <td className="text-end">
                {owner && (
                  <>
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => {
                        setResult({ ...pair, rate: rate ?? "" });
                        show(configured ? "Edit Rate" : "Set Fixed Rate");
                      }}
                    >
                      {!configured && <LockKeyhole />}
                      {t(configured ? "Edit" : "Lock")}
                    </Button>
                    {configured && (
                      <Button
                        variant="ghost"
                        size={automatic ? "sm" : "icon-sm"}
                        aria-label={t(restore)}
                        onClick={() => {
                          // Going back to the market rate is easy to undo; having no rate stops payments.
                          if (automatic) return act("remove-rate", pair);
                          setResult(pair);
                          show("Remove Rate");
                        }}
                      >
                        {automatic ? t(restore) : <Trash2 />}
                      </Button>
                    )}
                  </>
                )}
              </td>
            </tr>
          );
        })}
      </Table>
    </>
  );
}
