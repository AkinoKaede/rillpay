import { useState } from "react";
import { FormChoice } from "@/components/menu";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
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
}: {
  network: Network;
  selected?: Node;
  busy: boolean;
  act: Act;
}) {
  const restriction = roleRestriction(network, selected);
  const [addresses, setAddresses] = useState("");
  const lines = addresses.trim().split(/\n+/);
  const scheme = selected
    ? protocol(selected)
    : /^wss:/i.test(lines[0])
      ? "WSS"
      : "HTTPS";
  const multiple = lines.length > 1;
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        const values = new FormData(e.currentTarget);
        void act(selected ? "save" : "import", {
          ...Object.fromEntries(values),
          id: selected?.id,
          weight: Number(values.get("weight")),
          pinned: values.has("pinned"),
          clear_key: values.has("clear_key"),
        });
      }}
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
        <label className="flex-row">
          <input type="checkbox" name="clear_key" />
          {t("Delete API Key")}
        </label>
      )}
      <details className="advanced">
        <summary>{t("Advanced")}</summary>
        <label>
          {t("Provider")}
          <Input name="provider" defaultValue={selected?.provider} />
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
              defaultValue={selected?.weight ?? 1}
            />
          </label>
        </div>
        <label className="flex-row">
          <input
            type="checkbox"
            name="pinned"
            defaultChecked={selected?.pinned}
          />
          {t("Pin")}
        </label>
      </details>
      <Button disabled={busy}>{t("Save")}</Button>
    </form>
  );
}
