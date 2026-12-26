import { Webhook, Landmark, Wallet } from "lucide-react";
import { useState } from "react";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { Switch } from "@/components/ui/switch";
import { Submit, Field } from "@/components/form";
import { t } from "@/i18n";
import type { Dashboard, Application } from "@/lib/types";
import {
  CURRENCY_PATTERN,
  DECIMAL_PATTERN,
  normalizeDecimal,
} from "@/lib/validation";
type SettingsProps = {
  application: Application;
  save: (d: Record<string, unknown>) => Promise<unknown>;
};
export function SettingsForm({ application, save }: SettingsProps) {
  const [convert, setConvert] = useState(application.deposit_convert);
  const currency = application.deposit_currency;
  return (
    <Submit
      label="Save"
      action={({ webhook, ip_allowlist, ...d }) => {
        const deposit = {
          deposit_currency: d.deposit_currency.trim().toUpperCase(),
          deposit_precision: Number(d.deposit_precision),
          deposit_convert: convert,
        };
        const changed =
          deposit.deposit_currency !== currency.toUpperCase() ||
          deposit.deposit_precision !== application.deposit_precision ||
          convert !== application.deposit_convert;
        return save({
          webhook: webhook.trim(),
          ip_allowlist: ip_allowlist
            .split("\n")
            .map((value) => value.trim())
            .filter(Boolean),
          // A disabled credit token must not block changes to other settings.
          ...(changed && deposit),
        });
      }}
    >
      <section className="panel setting-section">
        <h3>
          <Wallet />
          {t("Deposits")}
        </h3>
        <div className="grid min-w-0 gap-4">
          <div className="split">
            <label>
              {t("Credit Currency")}
              <Input
                name="deposit_currency"
                defaultValue={currency}
                pattern={CURRENCY_PATTERN}
                maxLength={12}
                required
                className="uppercase"
              />
            </label>
            <label>
              {t("Credit Decimal Places")}
              <Input
                name="deposit_precision"
                type="number"
                min={0}
                max={48}
                step={1}
                defaultValue={application.deposit_precision}
                required
              />
            </label>
          </div>
          <label className="pair">
            {t("Convert Other Tokens")}
            <Switch checked={convert} onCheckedChange={setConvert} />
          </label>
          <small>
            {t(
              "Applies to new accounts. Set minimum deposits per token in Assets.",
            )}
          </small>
        </div>
      </section>
      <section className="panel setting-section">
        <h3>
          <Webhook />
          {t("Integration")}
        </h3>
        <div className="grid min-w-0 gap-4">
          <Field
            label="Webhook URL"
            type="url"
            name="webhook"
            initial={application.webhook || ""}
            required={false}
            maxLength={2048}
            spellCheck={false}
            placeholder="https://"
          />
          <label>
            {t("API IP Allowlist")}
            <Textarea
              name="ip_allowlist"
              dir="ltr"
              rows={3}
              autoComplete="off"
              spellCheck={false}
              defaultValue={application.ip_allowlist?.join("\n") ?? ""}
              placeholder={"203.0.113.0/24\n2001:db8::/32"}
              aria-describedby="ip-hint"
              className="font-mono [field-sizing:fixed]"
            />
          </label>
          <small id="ip-hint">
            {t(
              "One IPv4 or IPv6 CIDR per line, up to 100. Leave blank to allow any IP.",
            )}
          </small>
        </div>
      </section>
    </Submit>
  );
}

export function SweepSettings({
  config,
  save,
}: {
  config: Dashboard["config"];
  save: SettingsProps["save"];
}) {
  const [enabled, setEnabled] = useState(config.auto_sweep);
  return (
    <Submit
      label="Save"
      action={({ fee_percent, threshold, ...d }) =>
        save({
          ...d,
          threshold: normalizeDecimal(threshold),
          auto_sweep: enabled,
          fee_bps: Math.round(Number(fee_percent) * 100),
        })
      }
    >
      <section className="panel setting-section">
        <h3>
          <Landmark />
          {t("Sweep Settings for All Applications")}
        </h3>
        <div className="grid min-w-0 gap-4">
          <label className="pair">
            {t("Automatic Sweeps")}
            <Switch checked={enabled} onCheckedChange={setEnabled} />
          </label>
          <Field
            label="Batch Threshold (USD)"
            name="threshold"
            initial={config.threshold}
            inputMode="decimal"
            maxLength={60}
            pattern={DECIMAL_PATTERN}
            aria-describedby="batch-threshold-hint"
          />
          <small id="batch-threshold-hint">
            {t(
              "Balances on the same network count together. A batch can also trigger at 16 balances, a single $1,000 balance, or 24 hours.",
            )}
          </small>
          <label>
            {t("Fee Cap (%)")}
            <Input
              name="fee_percent"
              type="number"
              inputMode="decimal"
              min={0.01}
              max={100}
              step={0.01}
              defaultValue={config.fee_bps / 100}
              aria-describedby="fee-cap-hint"
              required
            />
          </label>
          <small id="fee-cap-hint">
            {t(
              "If a USD rate is missing for the network’s native coin or any asset in the batch, the fee cap is skipped.",
            )}
          </small>
        </div>
      </section>
    </Submit>
  );
}
