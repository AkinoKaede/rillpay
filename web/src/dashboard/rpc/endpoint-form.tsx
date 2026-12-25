import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { t } from "@/i18n";
import { title, type Node, type Payload } from "./node";

/** Edits one endpoint, or imports a list when none is selected. */
export function EndpointForm({
  selected,
  busy,
  act,
}: {
  selected?: Node;
  busy: boolean;
  act: (op: string, payload: Payload) => Promise<unknown>;
}) {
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
          defaultValue={selected?.url}
          placeholder={"https://rpc.example.com\nwss://rpc.example.com"}
        />
      </label>
      <label>
        {t("Provider")}
        <Input name="provider" defaultValue={selected?.provider} />
      </label>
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
          required
        />
      </label>
      <label>
        API Key (X-API-Key)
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
          {t("Delete")} API Key
        </label>
      )}
      <label className="flex-row">
        <input
          type="checkbox"
          name="pinned"
          defaultChecked={selected?.pinned}
        />
        {t("Pin")}
      </label>
      <Button disabled={busy}>{t("Save")}</Button>
    </form>
  );
}
