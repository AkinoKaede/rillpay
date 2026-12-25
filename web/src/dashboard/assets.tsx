import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { Address } from "@/components/address";
import { chainName } from "@/components/asset-icon";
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
  return (
    <Table
      label="Assets"
      headers={[
        "Asset",
        "Network",
        "Contract Address",
        "Minimum Deposit",
        "Status",
        "",
      ]}
      empty={!data.assets.length}
      emptyText="No Assets Yet"
    >
      {data.assets.map((a) => (
        <tr key={a.id}>
          <td>{assetLabel(data, a.id)}</td>
          <td>{chainName(a.chain)}</td>
          <td>
            {/^0x0+$/.test(a.contract) ? (
              t("Native")
            ) : (
              <Address value={a.contract} />
            )}
          </td>
          <td>
            <span className="flex items-center gap-1">
              {a.min_deposit} {a.symbol}
              {owner && (
                <Button
                  size="icon-sm"
                  variant="ghost"
                  aria-label={t("Edit Minimum Deposit") + " " + a.id}
                  onClick={() => {
                    setResult({
                      id: a.id,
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
          <td>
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
  );
}
