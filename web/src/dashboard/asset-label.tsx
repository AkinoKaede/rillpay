import { chainName, Icon } from "@/components/asset-icon";
import type { Dashboard as Data } from "@/lib/types";
export function assetLabel(data: Data, id: string) {
  const a = data.assets.find((v) => v.id === id);
  return a ? (
    <div className="inline-flex gap-3 items-center">
      <Icon asset={a} />
      <span>
        {a.symbol}
        <small>{chainName(a.chain)}</small>
      </span>
    </div>
  ) : (
    id
  );
}
