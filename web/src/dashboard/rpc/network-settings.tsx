import { standardName } from "@/components/asset-icon";
import { Field, Submit } from "@/components/form";
import { Switch } from "@/components/ui/switch";
import { date, labeled, t } from "@/i18n";
import { ConfirmationSettings } from "./confirmation-settings";
import type { Act, Network } from "./node";

export function NetworkSettings({
  network,
  busy,
  act,
}: {
  network: Network;
  busy: boolean;
  act: Act;
}) {
  return (
    <div className="network-settings">
      <section className="panel">
        <h3>{t("General")}</h3>
        <Submit
          key={`${network.chain}:${network.display_name ?? ""}:${network.poll_interval_ms ?? ""}`}
          label="Save"
          disabled={busy}
          action={({ display_name, poll_interval_ms }) =>
            act("network", {
              // An empty field goes back to the default.
              display_name: display_name.trim() || null,
              poll_interval_ms: Number(poll_interval_ms) || null,
            })
          }
        >
          <div>
            <Field
              name="display_name"
              label="Display Name"
              required={false}
              maxLength={40}
              initial={network.display_name ?? ""}
              placeholder={standardName(network.chain)}
            />
            <small>
              {t(
                "Shown in this dashboard only. Customers always see the standard name.",
              )}
            </small>
          </div>
          <div>
            <Field
              name="poll_interval_ms"
              label="Scan Interval (ms)"
              type="number"
              required={false}
              min={900}
              max={60000}
              step={1}
              initial={String(network.poll_interval_ms ?? "")}
              placeholder={String(network.default_poll_interval_ms)}
            />
            <small>
              {t(
                "Time between two checks for a new block. A longer interval sends fewer requests but finds payments later.",
              )}
            </small>
          </div>
        </Submit>
      </section>
      <section className="panel">
        <h3>{t("Confirmations")}</h3>
        <ConfirmationSettings
          key={`${network.chain}:${network.mode}:${network.depth}`}
          network={network}
          busy={busy}
          save={(values) => act("confirmations", values)}
        />
      </section>
      <section className="panel">
        <div className="pair">
          <h3>{t("Public RPC Monitoring")}</h3>
          <Switch
            disabled={busy || network.disabled}
            aria-label={t("Monitoring")}
            checked={network.monitoring}
            onCheckedChange={(enabled) => act("monitor", { enabled })}
          />
        </div>
        {!network.disabled && (
          <p>
            {t(
              "Checks every enabled endpoint regularly. Payment and subscription endpoints are always checked.",
            )}
          </p>
        )}
        <small>
          {labeled(
            "Last Discovery",
            network.discovered_at ? date(network.discovered_at) : "—",
          )}
        </small>
      </section>
    </div>
  );
}
