import {
  Landmark,
  LoaderCircle,
  ShieldCheck,
  Wallet,
  Webhook,
  Zap,
} from "lucide-react";
import { Fragment, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { Switch } from "@/components/ui/switch";
import { Submit, Field } from "@/components/form";
import { Choice } from "@/components/menu";
import { useModalLock } from "@/components/modal";
import { locale, t } from "@/i18n";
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

const DEFAULT_SWEEP = {
  currency: "USD",
  threshold: "50",
  largeThreshold: "1000",
  batchTrigger: "16",
  maxWaitHours: "24",
  feePercent: "1",
};

function formatNumber(raw: string) {
  const n = Number(normalizeDecimal(raw));
  return Number.isFinite(n)
    ? n.toLocaleString(locale, { maximumFractionDigits: 2 })
    : raw;
}

export function SweepSettings({
  config,
  currencies,
  save,
}: {
  config: Dashboard["config"];
  currencies: string[];
  save: SettingsProps["save"];
}) {
  const [pending, setPending] = useState(false);
  const [enabled, setEnabled] = useState(config.auto_sweep);
  const [currency, setCurrency] = useState(
    config.sweep_currency || DEFAULT_SWEEP.currency,
  );
  const [thresholdOn, setThresholdOn] = useState(config.threshold !== null);
  const [threshold, setThreshold] = useState(
    config.threshold ?? DEFAULT_SWEEP.threshold,
  );
  const [largeOn, setLargeOn] = useState(config.large_threshold !== null);
  const [largeThreshold, setLargeThreshold] = useState(
    config.large_threshold ?? DEFAULT_SWEEP.largeThreshold,
  );
  const [countOn, setCountOn] = useState(config.batch_trigger !== null);
  const [batchTrigger, setBatchTrigger] = useState(
    config.batch_trigger !== null
      ? String(config.batch_trigger)
      : DEFAULT_SWEEP.batchTrigger,
  );
  const [waitOn, setWaitOn] = useState(config.max_wait_hours !== null);
  const [maxWaitHours, setMaxWaitHours] = useState(
    config.max_wait_hours !== null
      ? String(config.max_wait_hours)
      : DEFAULT_SWEEP.maxWaitHours,
  );
  const [feePercent, setFeePercent] = useState(String(config.fee_bps / 100));

  useModalLock(pending);

  const hasTrigger = thresholdOn || largeOn || countOn || waitOn;
  const blocked = enabled && !hasTrigger;

  const summaryItems: { key: string; text: string }[] = [];
  if (thresholdOn && threshold.trim()) {
    summaryItems.push({
      key: "threshold",
      text: t("≥ {value} {currency} total", {
        value: formatNumber(threshold),
        currency,
      }),
    });
  }
  if (largeOn && largeThreshold.trim()) {
    summaryItems.push({
      key: "large",
      text: t("single ≥ {value} {currency}", {
        value: formatNumber(largeThreshold),
        currency,
      }),
    });
  }
  if (countOn && batchTrigger.trim()) {
    summaryItems.push({
      key: "count",
      text: t("{count} items", { count: formatNumber(batchTrigger) }),
    });
  }
  if (waitOn && maxWaitHours.trim()) {
    summaryItems.push({
      key: "wait",
      text: t("wait ≥ {hours}h", { hours: formatNumber(maxWaitHours) }),
    });
  }

  function resetDefaults() {
    setCurrency(DEFAULT_SWEEP.currency);
    setThresholdOn(true);
    setThreshold(DEFAULT_SWEEP.threshold);
    setLargeOn(true);
    setLargeThreshold(DEFAULT_SWEEP.largeThreshold);
    setCountOn(true);
    setBatchTrigger(DEFAULT_SWEEP.batchTrigger);
    setWaitOn(true);
    setMaxWaitHours(DEFAULT_SWEEP.maxWaitHours);
    setFeePercent(DEFAULT_SWEEP.feePercent);
  }

  return (
    <form
      onSubmit={async (e) => {
        e.preventDefault();
        if (pending || blocked) return;
        setPending(true);
        try {
          await save({
            auto_sweep: enabled,
            sweep_currency: currency,
            threshold: thresholdOn ? normalizeDecimal(threshold) : null,
            large_threshold: largeOn ? normalizeDecimal(largeThreshold) : null,
            batch_trigger: countOn ? Number(batchTrigger) : null,
            max_wait_hours: waitOn ? Number(maxWaitHours) : null,
            fee_bps: Math.round(Number(normalizeDecimal(feePercent)) * 100),
          });
        } finally {
          setPending(false);
        }
      }}
    >
      <section className="panel setting-section">
        <div className="setting-meta">
          <h3>
            <Landmark />
            {t("General")}
          </h3>
          <small>
            {t("Global schedule and valuation unit for automatic sweeps.")}
          </small>
        </div>
        <div className="grid min-w-0 gap-4">
          <div className="pair">
            <div className="min-w-0">
              <span className="sweep-row-label">{t("Automatic Sweeps")}</span>
              <small>
                {t("Runs every 30s and whenever balances or rates update.")}
              </small>
            </div>
            <Switch
              checked={enabled}
              onCheckedChange={setEnabled}
              aria-label={t("Automatic Sweeps")}
            />
          </div>
          <div className="sweep-divider" />
          <div className={`pair${enabled ? "" : " sweep-dimmed"}`}>
            <div className="min-w-0">
              <span className="sweep-row-label">{t("Valuation Currency")}</span>
              <small>
                {t(
                  "Uses your Exchange Rates feed for threshold and fee checks.",
                )}
              </small>
            </div>
            <Choice
              label="Valuation Currency"
              value={currency}
              options={currencies}
              format={(v) => v}
              onChange={setCurrency}
            />
          </div>
        </div>
      </section>

      <section className="panel setting-section">
        <div className="setting-meta">
          <h3>
            <Zap />
            {t("Triggers")}
          </h3>
          <small>
            {t(
              "Balances on the same network count together. Any enabled rule starts a batch.",
            )}
          </small>
        </div>
        <div className={`grid min-w-0 gap-3${enabled ? "" : " sweep-dimmed"}`}>
          <div className="sweep-rules">
            <div className="sweep-rule" data-enabled={thresholdOn}>
              <div className="sweep-rule-left">
                <Switch
                  size="sm"
                  checked={thresholdOn}
                  onCheckedChange={setThresholdOn}
                  aria-label={t("Enable batch value trigger")}
                />
                <div className="sweep-rule-info">
                  <div className="sweep-rule-title">
                    <label htmlFor="sweep-threshold">{t("Batch value")}</label>
                  </div>
                  <small>
                    {t("Combined network total after the quiet window")}
                  </small>
                </div>
              </div>
              <div className="unit-input" data-disabled={!thresholdOn}>
                <input
                  id="sweep-threshold"
                  name="threshold"
                  type="text"
                  inputMode="decimal"
                  maxLength={60}
                  pattern={DECIMAL_PATTERN}
                  required={thresholdOn}
                  disabled={!thresholdOn}
                  value={threshold}
                  onChange={(e) => setThreshold(e.target.value)}
                />
                <span className="unit-tag">{currency}</span>
              </div>
            </div>

            <div className="sweep-rule" data-enabled={largeOn}>
              <div className="sweep-rule-left">
                <Switch
                  size="sm"
                  checked={largeOn}
                  onCheckedChange={setLargeOn}
                  aria-label={t("Enable single balance trigger")}
                />
                <div className="sweep-rule-info">
                  <div className="sweep-rule-title">
                    <label htmlFor="sweep-large-threshold">
                      {t("Single balance")}
                    </label>
                    <span className="rule-pill">{t("Immediate")}</span>
                  </div>
                  <small>
                    {t("One balance hits threshold; skips quiet window")}
                  </small>
                </div>
              </div>
              <div className="unit-input" data-disabled={!largeOn}>
                <input
                  id="sweep-large-threshold"
                  name="large_threshold"
                  type="text"
                  inputMode="decimal"
                  maxLength={60}
                  pattern={DECIMAL_PATTERN}
                  required={largeOn}
                  disabled={!largeOn}
                  value={largeThreshold}
                  onChange={(e) => setLargeThreshold(e.target.value)}
                />
                <span className="unit-tag">{currency}</span>
              </div>
            </div>

            <div className="sweep-rule" data-enabled={countOn}>
              <div className="sweep-rule-left">
                <Switch
                  size="sm"
                  checked={countOn}
                  onCheckedChange={setCountOn}
                  aria-label={t("Enable balance count trigger")}
                />
                <div className="sweep-rule-info">
                  <div className="sweep-rule-title">
                    <label htmlFor="sweep-batch-trigger">
                      {t("Balance count")}
                    </label>
                  </div>
                  <small>
                    {t("Eligible balances queued on one network (1–64)")}
                  </small>
                </div>
              </div>
              <div className="unit-input" data-disabled={!countOn}>
                <input
                  id="sweep-batch-trigger"
                  name="batch_trigger"
                  type="number"
                  min={1}
                  max={64}
                  step={1}
                  required={countOn}
                  disabled={!countOn}
                  value={batchTrigger}
                  onChange={(e) => setBatchTrigger(e.target.value)}
                />
                <span className="unit-tag">{t("items")}</span>
              </div>
            </div>

            <div className="sweep-rule" data-enabled={waitOn}>
              <div className="sweep-rule-left">
                <Switch
                  size="sm"
                  checked={waitOn}
                  onCheckedChange={setWaitOn}
                  aria-label={t("Enable max wait trigger")}
                />
                <div className="sweep-rule-info">
                  <div className="sweep-rule-title">
                    <label htmlFor="sweep-max-wait">{t("Max wait")}</label>
                    <span className="rule-pill">{t("Immediate")}</span>
                  </div>
                  <small>
                    {t("Oldest balance age; skips deposit quiet window")}
                  </small>
                </div>
              </div>
              <div className="unit-input" data-disabled={!waitOn}>
                <input
                  id="sweep-max-wait"
                  name="max_wait_hours"
                  type="number"
                  min={1}
                  max={720}
                  step={1}
                  required={waitOn}
                  disabled={!waitOn}
                  value={maxWaitHours}
                  onChange={(e) => setMaxWaitHours(e.target.value)}
                />
                <span className="unit-tag">{t("hours")}</span>
              </div>
            </div>

            <div className="sweep-summary" aria-live="polite">
              {!enabled ? (
                t(
                  "Automatic sweeps are paused. Manual sweeps remain available.",
                )
              ) : blocked ? (
                <span className="sweep-warning">
                  {t(
                    "Enable at least one trigger rule while automatic sweeps are on.",
                  )}
                </span>
              ) : (
                <>
                  {t("Sweeps when")}{" "}
                  {summaryItems.map((item, index) => (
                    <Fragment key={item.key}>
                      {index > 0 && <span className="sweep-or">{t("or")}</span>}
                      <strong className="sweep-cond">{item.text}</strong>
                    </Fragment>
                  ))}
                </>
              )}
            </div>
          </div>
        </div>
      </section>

      <section className="panel setting-section">
        <div className="setting-meta">
          <h3>
            <ShieldCheck />
            {t("Fee Cap")}
          </h3>
          <small>{t("Enforced across every trigger above.")}</small>
        </div>
        <div className={`grid min-w-0 gap-3${enabled ? "" : " sweep-dimmed"}`}>
          <div className="pair">
            <div className="min-w-0">
              <label htmlFor="sweep-fee-cap" className="sweep-row-label">
                {t("Fee Cap (%)")}
              </label>
              <small>
                {t("Trims over-budget batches and defers dust balances.")}
              </small>
            </div>
            <div className="unit-input unit-input-compact">
              <input
                id="sweep-fee-cap"
                name="fee_percent"
                type="number"
                inputMode="decimal"
                min={0.01}
                max={100}
                step={0.01}
                value={feePercent}
                onChange={(e) => setFeePercent(e.target.value)}
                aria-describedby="fee-cap-hint"
                required
              />
              <span className="unit-tag unit-tag-compact">%</span>
            </div>
          </div>
          <small id="fee-cap-hint">
            {t(
              "If a {currency} rate is missing for the network’s native coin or any asset in the batch, the fee cap is skipped.",
              { currency },
            )}
          </small>
        </div>
      </section>

      <div className="sweep-actions">
        <Button
          type="button"
          variant="ghost"
          disabled={pending}
          onClick={resetDefaults}
        >
          {t("Reset defaults")}
        </Button>
        <Button disabled={pending || blocked} type="submit">
          {pending && <LoaderCircle className="animate-spin" />}
          {t("Save")}
        </Button>
      </div>
    </form>
  );
}
