import { chainName, Icon } from "@/components/asset-icon";
import { t } from "@/i18n";
import type { Dashboard as Data } from "@/lib/types";

export function assetLabel(data: Data, id: string | null, chain?: number) {
  const a = id ? data.assets.find((v) => v.id === id) : undefined;
  if (a) {
    return (
      <div className="inline-flex gap-3 items-center">
        <Icon asset={a} />
        <span>
          {a.symbol}
          <small>{chainName(a.chain)}</small>
        </span>
      </div>
    );
  }
  if (id) return id;
  if (chain !== undefined) {
    return (
      <div className="inline-flex gap-3 items-center">
        <Icon asset={{ symbol: "?", chain }} />
        <span>
          {t("Unknown Token")}
          <small>{chainName(chain)}</small>
        </span>
      </div>
    );
  }
  return t("Unknown Token");
}
