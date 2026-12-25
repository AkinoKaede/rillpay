import { useState } from "react";
import { chainName, NetworkIcon, standardName } from "@/components/asset-icon";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { t } from "@/i18n";
import { chainState } from "../network-status";
import { health, protocol, title, type Inventory } from "./node";

/** Every network in a fixed order, so a row never moves under the pointer. */
export function NetworkList({
  data,
  current,
  busy,
  open,
  accept,
}: {
  data: Inventory;
  current?: number;
  busy: boolean;
  open: (chain: number) => void;
  accept: (chain: number, accepting: boolean) => void;
}) {
  const [search, setSearch] = useState("");
  const term = search.trim().toLowerCase().replace(/^#/, "");
  const local = new Map(data.local.map((row) => [row.chain, row]));
  const networks = data.networks
    .filter(({ chain }) =>
      [chainName(chain), standardName(chain), chain]
        .join(" ")
        .toLowerCase()
        .includes(term),
    )
    .sort((a, b) => a.chain - b.chain);
  const hint = t("Network or Chain ID");
  return (
    <section className="network-list panel" aria-label={t("Networks")}>
      <Input
        type="search"
        aria-label={hint}
        placeholder={hint}
        spellCheck={false}
        value={search}
        onChange={(e) => setSearch(e.target.value)}
      />
      <ul>
        {networks.map(({ chain, accepting, disabled, starting }) => {
          const checked = data.nodes.filter(
            (n) =>
              n.chain === chain &&
              n.enabled &&
              n.role !== "monitor" &&
              !protocol(n).startsWith("WS") &&
              ["healthy", "degraded", "down"].includes(health(n)),
          );
          const row = local.get(chain);
          const state = row ? chainState(row) : "testing";
          const healthy = checked.filter((n) => n.health === "healthy").length;
          return (
            <li key={chain}>
              <button
                aria-current={chain === current ? "true" : undefined}
                onClick={() => open(chain)}
              >
                <NetworkIcon chain={chain} />
                <span>
                  <b>{chainName(chain)}</b>
                  <small>
                    {disabled ? (
                      t("Disabled")
                    ) : starting ? (
                      t("Starting")
                    ) : (
                      <>
                        <i className="state" data-status={state} />
                        {t(title(state))}
                        {!accepting && <span>{t("Payments Paused")}</span>}
                        {(checked.length > 0 || state !== "testing") && (
                          <span
                            className="ms-auto"
                            title={t(
                              "Healthy / checked payment and fallback endpoints",
                            )}
                          >
                            {checked.length
                              ? `${healthy} / ${checked.length}`
                              : t("Untested")}
                          </span>
                        )}
                      </>
                    )}
                  </small>
                </span>
              </button>
              <Switch
                size="sm"
                disabled={busy}
                aria-label={t("Enabled {name}", { name: chainName(chain) })}
                checked={accepting}
                onCheckedChange={(value) => accept(chain, value)}
              />
            </li>
          );
        })}
      </ul>
      {!networks.length && (
        <p className="py-6 text-center">
          {t(data.networks.length ? "No Matches" : "No Networks Yet")}
        </p>
      )}
    </section>
  );
}
