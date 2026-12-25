import { ArrowUpRight, KeyRound, Power, UserPlus } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { Copy } from "@/components/address";
import { t } from "@/i18n";
import type { Application } from "@/lib/types";
import { SettingsForm } from "./settings-form";

export function Settings({
  current,
  owner,
  act,
  show,
}: {
  current: Application;
  owner: boolean;
  act: (op: string, payload: Record<string, unknown>) => Promise<void>;
  show: (label: string) => void;
}) {
  return (
    <div className="settings">
      <div className="pair settings-application">
        <div>
          <h2>{current.name}</h2>
          <div className="flex items-center text-muted-foreground">
            <code>{current.id}</code>
            <Copy text={current.id} />
          </div>
        </div>
        <div className="actions">
          <a className="link" href="/docs/v1" target="_blank" rel="noreferrer">
            {t("API Reference")}
            <ArrowUpRight size={14} />
          </a>
          {owner && (
            <Button variant="outline" onClick={() => show("Invite")}>
              <UserPlus />
              {t("Invite")}
            </Button>
          )}
        </div>
      </div>
      {owner && (
        <>
          <section className="panel setting-section">
            <h3>
              <Power />
              {t("Status")}
            </h3>
            <div className="grid min-w-0 gap-4">
              <label className="pair">
                {t("Enabled")}
                <Switch
                  checked={current.enabled}
                  onCheckedChange={(enabled) =>
                    enabled
                      ? act("settings", { enabled })
                      : show("Disable Application")
                  }
                />
              </label>
              <small>
                {t(
                  "When off, the API, payment pages and dashboard actions stop working. Funds already sent are still credited.",
                )}
              </small>
            </div>
          </section>
          <section className="panel setting-section">
            <h3>
              <KeyRound />
              {t("Credentials")}
            </h3>
            <div className="actions">
              {(current.keyed
                ? ["Replace API Secret", "Replace Webhook Secret"]
                : ["Create API Keys"]
              ).map((label) => (
                <Button
                  key={label}
                  variant="outline"
                  onClick={() => show(label)}
                >
                  {t(current.keyed ? label : "Create")}
                </Button>
              ))}
            </div>
          </section>
          <SettingsForm
            key={JSON.stringify([
              current.id,
              current.deposit_currency,
              current.deposit_precision,
              current.deposit_convert,
              current.webhook,
              current.ip_allowlist,
            ])}
            application={current}
            save={(d) => act("settings", d)}
          />
        </>
      )}
    </div>
  );
}
