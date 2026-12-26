import { useState } from "react";
import { Submit } from "@/components/form";
import { FormChoice } from "@/components/menu";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { t } from "@/i18n";
import {
  protocol,
  roleLabels,
  roleRestriction,
  rolesFor,
  title,
  type Act,
  type Network,
  type Node,
} from "./node";

/** Edits one endpoint, or imports a list when none is selected. */
export function EndpointForm({
  network,
  selected,
  busy,
  act,
  close,
}: {
  network: Network;
  selected?: Node;
  busy: boolean;
  act: Act;
  close?: () => void;
}) {
  const restriction = roleRestriction(network, selected);
  const [addresses, setAddresses] = useState("");
  const [clearKey, setClearKey] = useState(false);
  const [pinned, setPinned] = useState(selected?.pinned ?? false);
  const lines = addresses.trim().split(/\n+/);
  const scheme = selected
    ? protocol(selected)
    : /^wss:/i.test(lines[0])
      ? "WSS"
      : "HTTPS";
  const multiple = lines.length > 1;
  return (
    <Submit
      label="Save"
      disabled={busy}
      close={close}
      action={(values) =>
        act(selected ? "save" : "import", {
          ...values,
          urls: values.urls.trim(),
          provider: values.provider?.trim() ?? "",
          id: selected?.id,
          weight: Number(values.weight) || 1,
          pinned,
          clear_key: clearKey,
        })
      }
    >
      <label>
        {t("Endpoint")} (HTTPS / WSS)
        <Textarea
          readOnly={!!selected}
          name="urls"
          required
          spellCheck={false}
          defaultValue={selected?.url}
          onChange={(e) => setAddresses(e.target.value)}
          placeholder={"https://rpc.example.com\nwss://rpc.example.com"}
        />
        <small>
          {t(
            selected?.hidden_key
              ? "The key in this address is stored encrypted and not shown."
              : "One per line. Parts of the address that look like a key are stored encrypted and not shown again.",
          )}
        </small>
      </label>
      {restriction || multiple ? (
        <small>
          {t(
            restriction ?? "Multiple endpoints are added for monitoring only.",
          )}
        </small>
      ) : (
        <label>
          {t("Role")}
          <FormChoice
            key={scheme}
            label="Role"
            name="role"
            defaultValue={selected?.role ?? "monitor"}
            options={rolesFor(scheme)}
            format={(role) => t(roleLabels[role])}
          />
          <small>
            {t(
              scheme.startsWith("WS")
                ? "New block notifications trigger a payment check over HTTPS."
                : "Endpoints used for payments are tested first. Each provider gets one vote.",
            )}
          </small>
        </label>
      )}
      <label>
        {t("API Key")} (X-API-Key)
        <Input
          name="key"
          type="password"
          autoComplete="new-password"
          placeholder={selected?.keyed ? "••••••••" : ""}
        />
      </label>
      {selected?.keyed && (
        <label className="pair">
          {t("Delete API Key")}
          <Switch checked={clearKey} onCheckedChange={setClearKey} />
        </label>
      )}
      <details className="advanced">
        <summary>{t("Advanced")}</summary>
        <label>
          {t("Provider")}
          <Input
            name="provider"
            maxLength={64}
            defaultValue={selected?.provider}
          />
        </label>
        <div className="split">
          <label>
            {t("Purpose")}
            <FormChoice
              label="Purpose"
              name="purpose"
              defaultValue={selected?.purpose || "read"}
              options={["read", "verify", "both"]}
              format={(purpose) => t(title(purpose))}
            />
          </label>
          <label>
            {t("Weight")}
            <Input
              name="weight"
              type="number"
              min={1}
              max={100}
              step={1}
              defaultValue={selected?.weight ?? 1}
            />
          </label>
        </div>
        <label className="pair">
          {t("Pin")}
          <Switch checked={pinned} onCheckedChange={setPinned} />
        </label>
      </details>
    </Submit>
  );
}
