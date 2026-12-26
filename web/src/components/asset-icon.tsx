import type { Asset } from "@/lib/types";
import seeds from "../../../resources/asset-seeds.json";
import networks from "../../../resources/networks.json";

const icons = import.meta.glob<string>(
  "../../node_modules/@web3icons/core/dist/svgs/{tokens,networks}/background/{ETH,USDT,USDC,DAI,WBTC,BNB,POL,AVAX,ethereum,optimism,binance-smart-chain,polygon,base,arbitrum-one,avalanche,CRO,XDAI,MON,S,OKB,SEI,MNT,CELO,BERA,cronos,gnosis,unichain,monad,sonic,plasma,x-layer,world,sei-network,mantle,celo,ink,linea,berachain,scroll}.svg.js",
  { eager: true, import: "default" },
);
const image = (name: string) => {
  const svg = Object.entries(icons).find(([path]) =>
    path.endsWith("/" + name + ".svg.js"),
  )?.[1];
  return svg ? "data:image/svg+xml," + encodeURIComponent(svg) : undefined;
};
/** The name customers see. */
export const standardName = (id: number) =>
  id === 10
    ? "Optimism"
    : networks.find((c) => c.chain_id === id)?.name.replace(" Mainnet", "") ||
      String(id);
// Only the dashboard fills this. A checkout must never show a renamed network,
// because someone could then pay on the wrong one.
let names = new Map<number, string>();
export function renameNetworks(
  settings: { chain: number; display_name: string | null }[],
) {
  names = new Map(
    settings.flatMap(({ chain, display_name }) =>
      display_name ? [[chain, display_name]] : [],
    ),
  );
}
export const chainName = (id: number) => names.get(id) ?? standardName(id);
export function NetworkIcon({ chain }: { chain: number }) {
  const network = image(
    seeds.network_icons[String(chain) as keyof typeof seeds.network_icons],
  );
  return (
    <span className="coin" aria-hidden="true">
      {network ? <img alt="" src={network} /> : chainName(chain)[0]}
    </span>
  );
}
export function TokenIcon({ symbol }: { symbol: string }) {
  const preset = seeds.assets.find((entry) => entry.symbol === symbol);
  const token = image(preset?.token_icon ?? symbol);
  return (
    <span className="coin coin-token" aria-hidden="true">
      {token ? <img alt="" src={token} /> : symbol[0]}
    </span>
  );
}
export function Icon({ asset }: { asset: Pick<Asset, "symbol" | "chain"> }) {
  const network = image(
    seeds.network_icons[
      String(asset.chain) as keyof typeof seeds.network_icons
    ],
  );
  const preset = seeds.assets.find(
    (entry) => entry.chain_id === asset.chain && entry.symbol === asset.symbol,
  );
  const token = image(preset?.token_icon ?? asset.symbol);
  return (
    <span className="coin" aria-hidden="true">
      {token ? <img alt="" src={token} /> : asset.symbol[0]}
      {network && <img className="network" alt="" src={network} />}
    </span>
  );
}
