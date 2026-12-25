import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { t } from "@/i18n";
import { modeLabels, type Network, type Payload } from "./node";

export function ConfirmationSettings({
  network,
  busy,
  save,
}: {
  network: Network;
  busy: boolean;
  save: (data: Payload) => void;
}) {
  const [mode, setMode] = useState<string>(network.mode);
  const [depth, setDepth] = useState(String(network.depth));
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        save({ mode, depth: Number(depth) });
      }}
    >
      <label>
        {t("Mode")}
        <select value={mode} onChange={(e) => setMode(e.target.value)}>
          {Object.entries(modeLabels).map(([key, label]) => (
            <option key={key} value={key}>
              {t(label)}
            </option>
          ))}
        </select>
      </label>
      {mode === "confirmations" && (
        <label>
          {t("Confirmations")}
          <Input
            type="number"
            required
            min={1}
            max={100000}
            value={depth}
            onChange={(e) => setDepth(e.target.value)}
          />
        </label>
      )}
      <div className="flex justify-between gap-2">
        <Button
          type="button"
          variant="outline"
          onClick={() => {
            setMode("confirmations");
            setDepth(String(network.default_confirmations));
          }}
        >
          {t("Reset")} ({network.default_confirmations})
        </Button>
        <Button disabled={busy}>{t("Save")}</Button>
      </div>
    </form>
  );
}
