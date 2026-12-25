import { useState } from "react";
import { Ellipsis, Pin } from "lucide-react";
import { Choice, Menu } from "@/components/menu";
import { Badge, Table } from "@/components/table";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { date, t } from "@/i18n";
import {
  health,
  latency,
  protocol,
  title,
  type Network,
  type Node,
  type Payload,
} from "./node";

export function Endpoints({
  network,
  nodes,
  search,
  busy,
  act,
  show,
}: {
  network: Network;
  nodes: Node[];
  search: string;
  busy: boolean;
  act: (op: string, payload: Payload) => Promise<boolean>;
  show: (modal: string, node: Node) => void;
}) {
  const [filters, filter] = useState<Record<string, string>>({});
  const [checked, check] = useState<number[]>([]);
  const rows = nodes.filter((n) => {
    const values: Record<string, string[]> = {
      Protocol: [protocol(n)],
      Status: [title(health(n, network.monitoring))],
      Source: [n.source],
      Purpose: [title(n.purpose)],
      Capability: n.capabilities.map(title),
    };
    return (
      (n.url + " " + n.provider).toLowerCase().includes(search) &&
      Object.entries(filters).every(
        ([key, value]) => key === value || values[key].includes(value),
      )
    );
  });
  const fields: Record<string, string[]> = {
    Protocol: ["HTTPS", "WSS"],
    Status: [
      "Healthy",
      "Degraded",
      "Down",
      "Stale",
      "Untested",
      "Disabled",
      "Testing",
    ],
    Source: [...new Set(nodes.map((n) => n.source))],
    Purpose: ["Read", "Verify", "Both"],
    Capability: ["Blocks", "Logs", "Receipts", "Subscribe"],
  };
  // Rows hidden by the search or a filter are never acted on.
  const chosen = rows.filter((n) => checked.includes(n.id)).map((n) => n.id);
  const ids = rows
    .filter((n) => n.enabled && (!chosen.length || chosen.includes(n.id)))
    .map((n) => n.id);
  return (
    <>
      <div className="panel">
        <div className="pair">
          <div>
            <h3>{t("Public RPC Monitoring")}</h3>
            <small>
              {t("Last Discovery")}:{" "}
              {network.discovered_at ? date(network.discovered_at) : "—"}
            </small>
          </div>
          <Switch
            disabled={busy}
            aria-label={t("Monitoring")}
            checked={network.monitoring}
            onCheckedChange={(enabled) => act("monitor", { enabled })}
          />
        </div>
      </div>
      <div className="toolbar">
        {Object.entries(fields).map(([key, opts]) => (
          <Choice
            key={key}
            value={filters[key] ?? key}
            options={[key, ...opts]}
            onChange={(value) => filter({ ...filters, [key]: value })}
          />
        ))}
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
      </div>
      <Table
        label="Endpoint"
        emptyText={nodes.length ? "No Matches" : "No Endpoints Yet"}
        headers={[
          "",
          "Endpoint",
          "Status",
          "Height",
          "Latency",
          "Capability",
          "Updated",
          "Enabled",
          "Actions",
        ]}
        empty={!rows.length}
      >
        {rows.map((n) => (
          <tr key={n.id}>
            <td>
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
            </td>
            <td>
              <button className="link" onClick={() => show("Details", n)}>
                {n.pinned && <Pin size={13} />}
                <span className="endpoint">{n.url}</span>
              </button>
              <small>
                {[
                  n.source,
                  t(title(n.purpose)),
                  t("Weight") + " " + n.weight,
                  n.keyed && "API Key",
                ]
                  .filter(Boolean)
                  .join(", ")}
              </small>
            </td>
            <td>
              <Badge status={health(n, network.monitoring)} />
              {n.error && <small>{n.error}</small>}
            </td>
            <td>{n.height ?? "—"}</td>
            <td>{latency(n.latency)}</td>
            <td>
              {n.capabilities.map((name) => t(title(name))).join(" / ") || "—"}
            </td>
            <td>{n.checked ? date(n.checked) : "—"}</td>
            <td>
              <Switch
                disabled={busy}
                aria-label={t("Enable") + " " + n.url}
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
                  ...["Details", "Edit", "Delete"].map((label) => ({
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
