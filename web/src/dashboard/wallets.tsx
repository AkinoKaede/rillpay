import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { QRCodeSVG } from "qrcode.react";
import { ChevronRight, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Address } from "@/components/address";
import { chainName, NetworkIcon } from "@/components/asset-icon";
import { Modal } from "@/components/modal";
import { Table, Badge } from "@/components/table";
import { t, locale, date, money } from "@/i18n";
import { api } from "@/lib/api";
import { explain, report } from "@/lib/errors";

type Entry = {
  chain: number;
  gas_checked: string | null;
  warning_runs: number;
  min_balance: string;
  wallet: {
    address: string;
    state: string;
    symbol: string;
    balance: string | null;
    usd: string | null;
    gwei: string | null;
    reserved: string;
    runs: number | null;
    fee: string | null;
    batch_fee: string | null;
    measured: boolean;
    last_sweep: string | null;
  } | null;
};
function walletStatus(wallet: Entry["wallet"]) {
  if (wallet?.state === "unknown") {
    if (wallet.balance && !wallet.gwei) return "gas price unavailable";
    if (!wallet.balance && wallet.gwei) return "balance unavailable";
  }
  return wallet?.state ?? "unknown";
}
const priority = ["empty", "critical", "low", "unknown", "healthy"];
function compact(value: string | null) {
  if (!value) return "—";
  return value.includes(".")
    ? value.replace(/0+$/, "").replace(/\.$/, "")
    : value;
}
export function Wallets({ open }: { open?: () => void }) {
  const [selected, select] = useState<number>();
  const [busy, setBusy] = useState(false);
  const query = useQuery({
    queryKey: ["gas"],
    queryFn: () => api<Entry[]>("gas-wallets"),
    refetchInterval: 30000,
  });
  const rows = [...(query.data ?? [])].sort(
    (a, b) =>
      priority.indexOf(a.wallet?.state ?? "unknown") -
      priority.indexOf(b.wallet?.state ?? "unknown"),
  );
  const low = rows.filter((n) => n.wallet?.state !== "healthy");
  const item = rows.find((n) => n.chain === selected);
  const wallet = item?.wallet;
  async function refresh() {
    setBusy(true);
    try {
      await api("gas-wallets", { refresh: true });
      await query.refetch();
    } catch (e) {
      report(e);
    } finally {
      setBusy(false);
    }
  }
  return (
    <section className={open ? "panel widget" : "wallet-list"}>
      <div className="pair">
        <h3>{open ? t("Sweep Fees") : t("Native Token Balances")}</h3>
        {open ? (
          <Button variant="ghost" size="sm" onClick={open}>
            {t("View")}
            <ChevronRight />
          </Button>
        ) : (
          <Button variant="outline" disabled={busy} onClick={refresh}>
            <RefreshCw className={busy ? "animate-spin" : ""} />
            {t("Refresh")}
          </Button>
        )}
      </div>
      {query.error && <p role="alert">{explain(query.error)}</p>}
      {open ? (
        <>
          <div className="pair">
            {t("Healthy")}
            <b>
              {query.data
                ? `${rows.length - low.length} / ${rows.length}`
                : "—"}
            </b>
          </div>
          {low.slice(0, 5).map(({ chain, wallet }) => (
            <button
              className="metric-row"
              key={chain}
              onClick={() => select(chain)}
            >
              <NetworkIcon chain={chain} />
              <span>
                {chainName(chain)}
                {wallet?.balance && (
                  <small title={wallet.balance}>
                    {Number(wallet.balance).toLocaleString(locale, {
                      maximumSignificantDigits: 7,
                    })}{" "}
                    {wallet.symbol}
                  </small>
                )}
              </span>
              <Badge status={walletStatus(wallet)} />
            </button>
          ))}
        </>
      ) : (
        <Table
          label={open ? "Sweep Fees" : "Native Token Balances"}
          headers={[
            "Network",
            "Executor",
            "Balance",
            "USD",
            "Gas Price",
            "Est. Sweeps",
            "Status",
            "Updated",
            "",
          ]}
          empty={!!query.data && !rows.length}
          emptyText="No Fee Wallets"
        >
          {rows.map(({ chain, wallet: w, gas_checked }) => (
            <tr key={chain}>
              <td>
                <span className="net-label">
                  <NetworkIcon chain={chain} />
                  {chainName(chain)}
                </span>
              </td>
              <td>{w && <Address value={w.address} />}</td>
              <td>
                {compact(w?.balance ?? null)} {w?.symbol}
              </td>
              <td>{money(w?.usd ?? null)}</td>
              <td>{w?.gwei ? compact(w.gwei) + " Gwei" : "—"}</td>
              <td>{w?.runs?.toLocaleString(locale) ?? "—"}</td>
              <td>
                <Badge status={walletStatus(w)} />
              </td>
              <td>{gas_checked ? date(gas_checked) : "—"}</td>
              <td>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => select(chain)}
                >
                  {t("View")}
                </Button>
              </td>
            </tr>
          ))}
        </Table>
      )}
      {item && (
        <Modal title={chainName(item.chain)} close={() => select(undefined)}>
          {wallet && (
            <>
              <div className="mx-auto bg-white p-3">
                <QRCodeSVG value={wallet.address} size={168} marginSize={4} />
              </div>
              <div>
                <Address value={wallet.address} full />
              </div>
              <div className="pair">
                {t("Balance")}
                <b>
                  {compact(wallet.balance)} {wallet.symbol}
                </b>
              </div>
              <div className="pair">
                {t("Reserved")}
                <b>
                  {compact(wallet.reserved)} {wallet.symbol}
                </b>
              </div>
              <div className="pair">
                {t(wallet.measured ? "Single Sweep" : "Estimated Fee")}
                <b>
                  {compact(wallet.fee)} {wallet.symbol}
                </b>
              </div>
              <div className="pair">
                {t("Batch Sweep")}
                <b>
                  {compact(wallet.batch_fee)} {wallet.symbol}
                </b>
              </div>
              <div className="pair">
                {t("Last Sweep")}
                <b>{wallet.last_sweep ? date(wallet.last_sweep) : "—"}</b>
              </div>
            </>
          )}
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              const data = new FormData(e.currentTarget);
              try {
                await api("rpc-threshold", {
                  chain: item.chain,
                  runs: Number(data.get("runs")),
                  minimum: data.get("minimum"),
                });
                select(undefined);
                await refresh();
              } catch (error) {
                report(error);
              }
            }}
          >
            <label>
              {t("Warn Below Balance")}
              <Input
                required
                name="minimum"
                inputMode="decimal"
                defaultValue={item.min_balance}
              />
            </label>
            <label>
              {t("Warn Below Sweeps")}
              <Input
                name="runs"
                type="number"
                min="1"
                max="100000"
                defaultValue={item.warning_runs}
                required
              />
            </label>
            <Button>{t("Save")}</Button>
          </form>
        </Modal>
      )}
    </section>
  );
}
