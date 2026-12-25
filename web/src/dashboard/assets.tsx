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
import { Pencil, Trash2 } from "lucide-react";
import { assetLabel } from "./asset-label";

// assetLabel renders icons; accessible names and dialogs need text.
const plainLabel = (a: Data["assets"][number]) =>
  `${a.symbol} (${chainName(a.chain)})`;

export function Assets({
  data,
  owner,
  act,
  show,
  setResult,
}: {
  data: Data;
  owner: boolean;
  act: (op: string, payload: Record<string, unknown>) => Promise<void>;
  show: (label: string) => void;
  setResult: (value: Record<string, string>) => void;
}) {
  const [search, setSearch] = useState("");
  const [status, setStatus] = useState("Any Status");
  const term = search.trim().toLowerCase();
  const assets = data.assets.filter(
    (a) =>
      `${plainLabel(a)} ${a.contract}`.toLowerCase().includes(term) &&
      (status === "Any Status" ||
        (status === "Enabled") === (a.connected && a.enabled)),
  );
  return (
    <>
      <div className="toolbar">
        <Input
          type="search"
          aria-label={t("Asset, Network or Contract Address")}
          placeholder={t("Asset, Network or Contract Address")}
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
      </div>
      <Table
        stacked
        label="Assets"
        headers={["Asset", "Contract Address", "Minimum Deposit", "Status", ""]}
        empty={!assets.length}
        emptyText={data.assets.length ? "No Matches" : "No Assets Yet"}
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
                    aria-label={t("Edit Minimum Deposit") + " " + plainLabel(a)}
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
                  aria-label={t("Remove Asset") + " " + plainLabel(a)}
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
