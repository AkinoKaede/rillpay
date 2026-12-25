import { useState } from "react";
import { ChevronDown, Ellipsis, ListFilter, Pin, Plus } from "lucide-react";
import { Choice, Menu } from "@/components/menu";
import { Badge, Table } from "@/components/table";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { labeled, t } from "@/i18n";
import {
  health,
  latency,
  protocol,
  roleLabels,
  roleRestriction,
  sourceLabel,
  roles,
  title,
  type Act,
  type Network,
  type Node,
} from "./node";

export function Endpoints({
  network,
  nodes,
  busy,
  act,
  show,
}: {
  network: Network;
  nodes: Node[];
  busy: boolean;
  act: Act;
  show: (modal: string, node?: Node) => void;
}) {
  const [search, setSearch] = useState("");
  const [more, setMore] = useState(false);
  const [filters, filter] = useState<Record<string, string>>({});
  const [checked, check] = useState<number[]>([]);
  const term = search.trim().toLowerCase();
  const rows = nodes.filter((n) => {
    const values: Record<string, string[]> = {
      Role: [roleLabels[n.role]],
      Status: [title(health(n, network.monitoring))],
      Protocol: [protocol(n)],
      Source: [sourceLabel(n.source)],
      Purpose: [title(n.purpose)],
      Capability: n.capabilities.map(title),
    };
    return (
      (n.url + " " + n.provider).toLowerCase().includes(term) &&
      Object.entries(filters).every(
        ([key, value]) => key === value || values[key].includes(value),
      )
    );
  });
  const fields: Record<string, string[]> = {
    Role: roles.map((role) => roleLabels[role]),
    Status: [
      "Healthy",
      "Degraded",
      "Down",
      "Stale",
      "Untested",
      "Disabled",
      "Testing",
    ],
    Protocol: [...new Set(["HTTPS", "WSS", ...nodes.map(protocol)])],
    Source: [...new Set(nodes.map((n) => sourceLabel(n.source)))],
    Purpose: ["Read", "Verify", "Both"],
    Capability: ["Blocks", "Logs", "Receipts", "Subscribe"],
  };
  const choices = (keys: string[]) =>
    keys.map((key) => (
      <Choice
        key={key}
        label={key}
        value={filters[key] ?? key}
        options={[key, ...fields[key]]}
        onChange={(value) => filter({ ...filters, [key]: value })}
      />
    ));
  const extra = ["Protocol", "Source", "Purpose", "Capability"];
  // Rows hidden by the search or a filter are never acted on.
  const chosen = rows.filter((n) => checked.includes(n.id)).map((n) => n.id);
  const ids = rows
    .filter((n) => n.enabled && (!chosen.length || chosen.includes(n.id)))
    .map((n) => n.id);
  const hint = t("Provider or URL");
  return (
    <>
      <div className="toolbar">
        <Input
          type="search"
          aria-label={hint}
          placeholder={hint}
          spellCheck={false}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
        {choices(["Role", "Status"])}
        <Button
          variant="outline"
          aria-expanded={more}
          onClick={() => {
            // Filters nobody can see must not keep hiding rows.
            if (more)
              filter(
                Object.fromEntries(
                  Object.entries(filters).filter(([k]) => !extra.includes(k)),
                ),
              );
            setMore(!more);
          }}
        >
          <ListFilter />
          {t(more ? "Fewer Filters" : "More Filters")}
        </Button>
        {more && choices(extra)}
      </div>
      <div className="toolbar">
        <Button
          variant="outline"
          disabled={busy || !ids.length}
          onClick={() => act("test", { ids }).then((done) => done && check([]))}
        >
          {t("Test")} ({ids.length})
        </Button>
        {chosen.length > 0 &&
          [true, false].map((enabled) => (
            <Button
              key={String(enabled)}
              variant="outline"
              disabled={busy}
              onClick={() =>
                act("toggle", { ids: chosen, enabled }).then(
                  (done) => done && check([]),
                )
              }
            >
              {t(enabled ? "Enable" : "Disable")}
            </Button>
          ))}
        <Button
          variant="outline"
          disabled={busy}
          onClick={() => act("discover")}
        >
          {t("Discover")}
        </Button>
        <Button
          variant="outline"
          disabled={busy}
          onClick={() => show("Lookup")}
        >
          {t("Diagnose")}
        </Button>
        <Button
          className="ml-auto"
          disabled={busy}
          onClick={() => show("Add / Import")}
        >
          <Plus />
          {t("Add")}
        </Button>
      </div>
      <Table
        stacked
        label="Endpoints"
        emptyText={nodes.length ? "No Matches" : "No Endpoints Yet"}
        headers={["Endpoint", "Role", "Status", "Latency", "Enabled", ""]}
        empty={!rows.length}
      >
        {rows.map((n) => (
          <tr key={n.id}>
            <td>
              <div className="endpoint-cell">
                <input
                  type="checkbox"
                  aria-label={n.url}
                  checked={checked.includes(n.id)}
                  onChange={(e) =>
                    check(
                      e.target.checked
                        ? [...checked, n.id]
                        : checked.filter((id) => id !== n.id),
                    )
                  }
                />
                <div>
                  <button className="link" onClick={() => show("Details", n)}>
                    {n.pinned && <Pin size={13} />}
                    <span className="endpoint">{n.url}</span>
                  </button>
                  <small>
                    {[
                      t(sourceLabel(n.source)),
                      n.automatic && t("Automatic"),
                      n.deployed ? protocol(n) : t(title(n.purpose)),
                      !n.deployed && t("Weight {weight}", { weight: n.weight }),
                      (n.keyed || (n.hidden_key && !n.deployed)) &&
                        t("API Key"),
                    ]
                      .filter(Boolean)
                      .join(", ")}
                  </small>
                </div>
              </div>
            </td>
            <td data-label={t("Role")}>
              {roleRestriction(network, n) ? (
                <span className="badge" data-role={n.role}>
                  {t(roleLabels[n.role])}
                </span>
              ) : (
                <Menu
                  trigger={
                    <Button
                      variant="outline"
                      size="sm"
                      disabled={busy}
                      data-role={n.role}
                      aria-label={labeled("Role", t(roleLabels[n.role]))}
                    >
                      {t(roleLabels[n.role])}
                      <ChevronDown />
                    </Button>
                  }
                  items={roles
                    .filter(
                      (role) =>
                        role !== "live" || !protocol(n).startsWith("WS"),
                    )
                    .map((role) => ({
                      label: t(roleLabels[role]),
                      active: n.role === role,
                      action: () => {
                        if (n.role !== role)
                          void act("role", { id: n.id, role });
                      },
                    }))}
                />
              )}
            </td>
            <td data-label={t("Status")}>
              <Badge status={health(n, network.monitoring)} />
              {n.error && <small>{n.error}</small>}
            </td>
            <td data-label={t("Latency")}>
              {latency(n.latency)}
              {n.height != null && (
                <small title={t("Height")}>{n.height}</small>
              )}
            </td>
            <td data-label={t("Enabled")}>
              <Switch
                disabled={busy}
                aria-label={t("Enabled {name}", { name: n.url })}
                checked={n.enabled}
                onCheckedChange={(enabled) =>
                  act("toggle", { ids: [n.id], enabled })
                }
              />
            </td>
            <td>
              <Menu
                trigger={
                  <Button
                    variant="ghost"
                    disabled={busy}
                    size="icon"
                    aria-label={t("Actions")}
                  >
                    <Ellipsis />
                  </Button>
                }
                items={[
                  {
                    label: t("Test"),
                    action: () => act("test", { ids: [n.id] }),
                  },
                  ...(n.deployed
                    ? ["Details"]
                    : ["Details", "Edit", "Delete"]
                  ).map((label) => ({
                    label: t(label),
                    action: () => show(label, n),
                  })),
                ]}
              />
            </td>
          </tr>
        ))}
      </Table>
    </>
  );
}
