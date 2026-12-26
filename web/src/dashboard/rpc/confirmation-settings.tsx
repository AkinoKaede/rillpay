import { useState } from "react";
import { LoaderCircle } from "lucide-react";
import { Choice } from "@/components/menu";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { t } from "@/i18n";
import { report } from "@/lib/errors";
import { modeLabels, type Network, type Payload } from "./node";

export function ConfirmationSettings({
  network,
  busy,
  save,
}: {
  network: Network;
  busy: boolean;
  save: (data: Payload) => Promise<unknown>;
}) {
  const [mode, setMode] = useState(network.mode);
  const [depth, setDepth] = useState(String(network.depth));
  const [saving, setSaving] = useState(false);
  const defaultMode = network.default_confirmation_mode;
  const resetLabel =
    defaultMode === "confirmations"
      ? network.default_confirmations
      : t(modeLabels[defaultMode]);
  return (
    <form
      onSubmit={async (event) => {
        event.preventDefault();
        const count = Number(depth);
        const valid = Number.isInteger(count) && count >= 1 && count <= 100000;
        if (mode === "confirmations" && !valid) {
          report(Error("INVALID_INPUT"));
          return;
        }
        setSaving(true);
        try {
          await save({ mode, depth: valid ? count : network.depth });
        } finally {
          setSaving(false);
        }
      }}
    >
      <label>
        {t("Mode")}
        <Choice
          label="Mode"
          value={mode}
          options={Object.keys(modeLabels) as Network["mode"][]}
          format={(key) => t(modeLabels[key])}
          onChange={setMode}
        />
      </label>
      {mode === "confirmations" && (
        <label>
          {t("Confirmations")}
          <Input
            type="number"
            required
            min={1}
            max={100000}
            step={1}
            value={depth}
            onChange={(e) => setDepth(e.target.value)}
          />
        </label>
      )}
      <div className="flex justify-between gap-2">
        <Button
          type="button"
          variant="outline"
          disabled={busy || saving}
          onClick={() => {
            setMode(defaultMode);
            setDepth(String(network.default_confirmations));
          }}
        >
          {t("Reset")} ({resetLabel})
        </Button>
        <Button disabled={busy || saving}>
          {saving && <LoaderCircle className="animate-spin" />}
          {t("Save")}
        </Button>
      </div>
    </form>
  );
}
