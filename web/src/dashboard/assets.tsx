import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { Address } from "@/components/address";
import { chainName } from "@/components/asset-icon";
import { Choice } from "@/components/menu";
import { Table } from "@/components/table";
import { t } from "@/i18n";
import type { Dashboard as Data } from "@/lib/types";
import { Pencil, Plus, Trash2 } from "lucide-react";
import { assetLabel } from "./asset-label";

// assetLabel renders icons; accessible names and dialogs need text.
const plainLabel = (a: Data["assets"][number]) =>
  `${a.symbol} (${chainName(a.chain)})`;

/** The assets of one network. */
export function Assets({
  data,
  owner,
  act,
  show,
  setResult,
  chain,
}: {
  data: Data;
  owner: boolean;
  act: (op: string, payload: Record<string, unknown>) => Promise<void>;
  show: (label: string) => void;
  setResult: (value: Record<string, string>) => void;
  chain: number;
}) {
  const [search, setSearch] = useState("");
  const [status, setStatus] = useState("Any Status");
  const term = search.trim().toLowerCase();
  const listed = data.assets.filter((a) => a.chain === chain);
  const assets = listed.filter(
    (a) =>
      `${a.symbol} ${a.contract}`.toLowerCase().includes(term) &&
      (status === "Any Status" ||
        (status === "Enabled") === (a.connected && a.enabled)),
  );
  return (
    <>
      <div className="toolbar">
        <Input
          type="search"
          aria-label={t("Asset or Contract Address")}
          placeholder={t("Asset or Contract Address")}
          spellCheck={false}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
        <Choice
          label="Status"
          value={status}
          options={["Any Status", "Enabled", "Disabled"]}
          onChange={setStatus}
        />
        {owner && (
          <Button
            className="ml-auto"
            onClick={() => {
              setResult({ chain: String(chain) });
              show("Add Asset");
            }}
          >
            <Plus />
            {t("Add")}
          </Button>
        )}
      </div>
      <Table
        stacked
        label="Assets"
        headers={["Asset", "Contract Address", "Minimum Deposit", "Status", ""]}
        empty={!assets.length}
        emptyText={listed.length ? "No Matches" : "No Assets Yet"}
      >
        {assets.map((a) => (
          <tr key={a.id}>
            <td>{assetLabel(data, a.id)}</td>
            <td data-label={t("Contract Address")}>
              {/^0x0+$/.test(a.contract) ? (
                t("Native")
              ) : (
                <Address value={a.contract} />
              )}
            </td>
            <td data-label={t("Minimum Deposit")}>
              <span className="flex items-center gap-1">
                {a.min_deposit} {a.symbol}
                {owner && (
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    aria-label={t("Edit Minimum Deposit {asset}", {
                      asset: plainLabel(a),
                    })}
                    onClick={() => {
                      setResult({
                        id: a.id,
                        label: plainLabel(a),
                        amount: a.min_deposit,
                        unit: a.symbol,
                      });
                      show("Edit Minimum Deposit");
                    }}
                  >
                    <Pencil />
                  </Button>
                )}
              </span>
            </td>
            <td data-label={t("Status")}>
              {a.connected ? (
                <Switch
                  aria-label={plainLabel(a)}
                  disabled={!owner}
                  checked={a.enabled}
                  onCheckedChange={(enabled) =>
                    act("asset", { id: a.id, enabled })
                  }
                />
              ) : (
                <small>{t("Offline")}</small>
              )}
            </td>
            <td>
              {owner && !a.preset && (
                <Button
                  size="icon"
                  variant="ghost"
                  aria-label={t("Remove Asset {asset}", {
                    asset: plainLabel(a),
                  })}
                  title={t("Remove Asset")}
                  onClick={() => {
                    setResult({ id: a.id, label: plainLabel(a) });
                    show("Remove Asset");
                  }}
                >
                  <Trash2 />
                </Button>
              )}
            </td>
          </tr>
        ))}
      </Table>
    </>
  );
}
