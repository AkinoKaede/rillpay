import { useState } from "react";
import { Check, ChevronRight } from "lucide-react";
import { Address } from "@/components/address";
import { chainName, Icon, NetworkIcon } from "@/components/asset-icon";
import { t } from "@/i18n";
import type { Asset } from "@/lib/types";

type Choice = Pick<Asset, "id" | "chain" | "symbol" | "contract">;

export function AssetPicker({
  assets,
  selected,
  choose,
  disabled = false,
}: {
  assets: Choice[];
  selected?: Choice;
  choose: (id: string) => void;
  disabled?: boolean;
}) {
  const [coin, setCoin] = useState("");
  const groups = new Map<string, Choice[]>();
  for (const asset of assets) {
    const group = groups.get(asset.symbol);
    if (group) group.push(asset);
    else groups.set(asset.symbol, [asset]);
  }
  const symbols = [...groups.keys()];
  const active =
    selected?.symbol ||
    (groups.has(coin) ? coin : symbols.length === 1 ? symbols[0] : "");
  const networks = groups.get(active) ?? [];
  const maxNetworks = Math.max(
    ...Array.from(groups.values(), (group) => group.length),
  );

  function selectSymbol(symbol: string) {
    if (symbol === active) return;
    setCoin(symbol);
    const choices = groups.get(symbol);
    choose(choices?.length === 1 ? choices[0].id : "");
  }

  return (
    <div className="options">
      <h3>{t("Asset")}</h3>
      <div className="asset-grid symbols">
        {symbols.map((symbol) => (
          <button
            type="button"
            key={symbol}
            aria-pressed={symbol === active}
            disabled={disabled}
            onClick={() => selectSymbol(symbol)}
          >
            <Icon asset={{ symbol, chain: 0 }} />
            <span>{symbol}</span>
          </button>
        ))}
      </div>
      {active && (
        <>
          <h3>{t("Network")}</h3>
          <div
            className="asset-grid networks"
            data-count={Math.min(maxNetworks, 4)}
          >
            {networks.map((asset) => {
              const duplicate = networks.some(
                (other) => other.id !== asset.id && other.chain === asset.chain,
              );
              const current = asset.id === selected?.id;
              return (
                <button
                  type="button"
                  key={asset.id}
                  aria-pressed={current}
                  disabled={disabled}
                  onClick={() => choose(asset.id)}
                >
                  <NetworkIcon chain={asset.chain} />
                  <span>
                    {chainName(asset.chain)}
                    {duplicate && (
                      <small>
                        <Address value={asset.contract} copyable={false} />
                      </small>
                    )}
                  </span>
                  {current ? <Check size={17} /> : <ChevronRight size={17} />}
                </button>
              );
            })}
          </div>
        </>
      )}
    </div>
  );
}
