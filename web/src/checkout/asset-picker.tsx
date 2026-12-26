import { type RefObject, useLayoutEffect, useRef, useState } from "react";
import { Check, ChevronRight } from "lucide-react";
import { Address } from "@/components/address";
import { chainName, Icon, NetworkIcon } from "@/components/asset-icon";
import { msg, t } from "@/i18n";
import type { Asset } from "@/lib/types";

type Choice = Pick<Asset, "id" | "chain" | "symbol" | "contract">;

const WIDE_CARD = 620;
const DIRECT_LIMIT_WIDE = 12;
const DIRECT_LIMIT_NARROW = 6;

function useWideCard(ref: RefObject<HTMLDivElement | null>) {
  const [wide, setWide] = useState(
    () => typeof window === "undefined" || window.innerWidth >= WIDE_CARD,
  );
  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    const host =
      node.closest<HTMLElement>(".checkout, .deposit-widget") ??
      node.closest<HTMLElement>(".pay-card") ??
      node;
    const measure = () => {
      const style = getComputedStyle(host);
      const inline =
        host.clientWidth -
        parseFloat(style.paddingLeft) -
        parseFloat(style.paddingRight);
      setWide(inline >= WIDE_CARD);
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => {
      setWide(entry.contentRect.width >= WIDE_CARD);
    });
    observer.observe(host);
    return () => observer.disconnect();
  }, [ref]);
  return wide;
}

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
  const root = useRef<HTMLDivElement>(null);
  const wide = useWideCard(root);
  const [coin, setCoin] = useState("");
  if (assets.length === 1) {
    const only = assets[0];
    return (
      <div ref={root} className="options single">
        <Icon asset={only} />
        <strong>{only.symbol}</strong>
        <span>{chainName(only.chain)}</span>
      </div>
    );
  }

  const direct =
    assets.length <= (wide ? DIRECT_LIMIT_WIDE : DIRECT_LIMIT_NARROW);
  const compact = !wide || assets.length > 4;

  function renderChoices(choices: Choice[]) {
    return choices.map((asset) => {
      const duplicate = choices.some(
        (other) =>
          other.id !== asset.id &&
          other.symbol === asset.symbol &&
          other.chain === asset.chain,
      );
      const current = asset.id === selected?.id;
      const network = chainName(asset.chain);
      return (
        <button
          type="button"
          key={asset.id}
          aria-pressed={current}
          disabled={disabled}
          onClick={() => choose(asset.id)}
        >
          {direct ? (
            <Icon asset={asset} />
          ) : (
            <NetworkIcon chain={asset.chain} />
          )}
          <span>
            {direct ? asset.symbol : network}
            {direct && <small>{network}</small>}
            {duplicate && (
              <small>
                <Address value={asset.contract} copyable={false} />
              </small>
            )}
          </span>
          {current ? <Check size={17} /> : <ChevronRight size={17} />}
        </button>
      );
    });
  }

  if (direct) {
    return (
      <div ref={root} className="options">
        <h3>{msg.paymentOptions}</h3>
        <div
          className={
            compact ? "asset-grid direct compact" : "asset-grid direct"
          }
        >
          {renderChoices(assets)}
        </div>
      </div>
    );
  }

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
    <div ref={root} className="options">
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
            {renderChoices(networks)}
          </div>
        </>
      )}
    </div>
  );
}
