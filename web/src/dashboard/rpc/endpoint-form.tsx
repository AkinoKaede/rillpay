import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { t } from "@/i18n";
import {
  protocol,
  roleLabels,
  roles,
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
  const payments =
    network.live_roles && (!selected || protocol(selected) === "HTTPS");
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
      {payments ? (
        <label>
          {t("Role")}
          <select name="role" defaultValue={selected?.role ?? "monitor"}>
            {roles.map((role) => (
              <option key={role} value={role}>
                {t(roleLabels[role])}
              </option>
            ))}
          </select>
          <small>
            {t(
              "Endpoints used for payments are tested first. They cannot confirm a payment without an endpoint configured on the server.",
            )}
          </small>
        </label>
      ) : (
        <small>
          {t(
            network.live_roles
              ? "Only HTTPS endpoints can be used for payments."
              : "Endpoints added on this network can only be monitored.",
          )}
        </small>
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
            <select name="purpose" defaultValue={selected?.purpose || "read"}>
              {["read", "verify", "both"].map((k) => (
                <option key={k} value={k}>
                  {t(title(k))}
                </option>
              ))}
            </select>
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
