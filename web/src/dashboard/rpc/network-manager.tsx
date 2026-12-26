import { useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, Ban, Info, RefreshCw } from "lucide-react";
import { Tabs } from "radix-ui";
import { toast } from "sonner";
import { Copy } from "@/components/address";
import { chainName, NetworkIcon } from "@/components/asset-icon";
import { DetailList, DetailRow } from "@/components/details";
import { ErrorState } from "@/components/error-state";
import { LoadingRows } from "@/components/loading";
import { Choice } from "@/components/menu";
import { Confirm, Modal } from "@/components/modal";
import { Badge } from "@/components/table";
import { Button } from "@/components/ui/button";
import { date, t } from "@/i18n";
import { api } from "@/lib/api";
import { explain } from "@/lib/errors";
import { chainState, lag, successRate } from "../network-status";
import { EndpointForm } from "./endpoint-form";
import { Endpoints } from "./endpoints";
import { HostBlocklist } from "./host-blocklist";
import { Lookup } from "./lookup";
import { NetworkList } from "./network-list";
import { NetworkSettings } from "./network-settings";
import {
  latency,
  protocol,
  roleLabels,
  title,
  type Inventory,
  type Node,
  type Payload,
} from "./node";

const statusLabels = {
  enabled: "Enabled",
  paused: "Payments Paused",
  disabled: "Disabled",
};
const statuses = Object.keys(statusLabels) as (keyof typeof statusLabels)[];

// These answer with how many endpoints they reached.
const counted: Record<string, string> = {
  test: "Testing {count} endpoints",
  "test-all": "Testing {count} endpoints",
  discover: "{count} endpoints added",
  import: "{count} endpoints added",
};
function done(op: string, payload: Payload, count: number) {
  if (counted[op]) return t(counted[op], { count });
  if (op === "remove") return t("Deleted");
  if (op === "toggle" || op === "monitor")
    return t(payload.enabled ? "Enabled" : "Disabled");
  if (op === "network" && "accepting" in payload)
    return t(
      payload.accepting
        ? "Enabled"
        : payload.disabled
          ? "Disabled"
          : "Payments Paused",
    );
  return t("Saved");
}

/** Lists the networks beside the one that is open. Narrow screens show one of the two. */
export function NetworkManager({
  chain: requested,
  tab,
  open,
  changed,
  assets,
}: {
  chain?: number;
  tab: string;
  open: (chain?: number, tab?: string) => void;
  /** Called after a change that the rest of the dashboard shows too. */
  changed: () => Promise<unknown>;
  assets: (chain: number) => ReactNode;
}) {
  const [modal, show] = useState("");
  const [selected, edit] = useState<Node>();
  const [disabling, disable] = useState<number>();
  const [busy, setBusy] = useState(false);
  const query = useQuery({
    queryKey: ["rpc"],
    queryFn: () => api<Inventory>("rpc-nodes"),
    refetchInterval: (q) =>
      q.state.data?.nodes.some((n) => n.requested) ||
      q.state.data?.networks.some((n) => n.starting)
        ? 3000
        : 30000,
  });
  const data = query.data;
  if (!data)
    return query.error ? (
      <ErrorState error={query.error} retry={() => query.refetch()} />
    ) : (
      <LoadingRows />
    );
  const chosen = data.networks.find((n) => n.chain === requested);
  // Wide screens have room for a network before one is chosen.
  const network =
    chosen ?? data.networks.toSorted((a, b) => a.chain - b.chain).at(0);
  const chain = network?.chain;

  async function act(op: string, payload: Payload = {}) {
    setBusy(true);
    // The gateway tests an endpoint before it uses it for payments.
    const tested = !!payload.role && payload.role !== "monitor";
    const id = tested ? toast.loading(t("Testing the endpoint…")) : undefined;
    try {
      const response = await api<{ count: number }>("rpc-" + op, {
        chain,
        ...payload,
      });
      toast.success(done(op, payload, response.count), { id });
      show("");
      await Promise.all([query.refetch(), op === "network" && changed()]);
      return true;
    } catch (e) {
      toast.error(explain(e), { id });
      return false;
    } finally {
      setBusy(false);
    }
  }
  function changeState(chain: number, state: keyof typeof statusLabels) {
    if (
      state === "paused" &&
      data?.networks.find((n) => n.chain === chain)?.disabled
    )
      return void act("network", { chain, accepting: false, disabled: false });
    if (state === "enabled")
      return void act("network", { chain, accepting: true, disabled: false });
    disable(chain);
    show(state === "disabled" ? "Disable Network" : "Pause Payments");
  }

  const local = data.local.find((n) => n.chain === chain);
  const stats = local && [
    ["Latest Block", local.head ?? "—"],
    ["Scanned Block", local.height ?? "—"],
    ["Settled Block", local.settled ?? "—"],
    ["Lag", lag(local)],
    ["Success Rate", successRate(local)],
    ["Latency", latency(local.latency)],
  ];
  return (
    <div className="network-manager" data-open={chosen ? "" : undefined}>
      <div className="toolbar network-tools">
        <small>{t("{count} networks", { count: data.networks.length })}</small>
        <small>{t("{count} endpoints", { count: data.nodes.length })}</small>
        <div className="actions ml-auto">
          <Button variant="outline" onClick={() => show("Host Blocklist")}>
            <Ban />
            {t("Host Blocklist")}
          </Button>
          <Button
            variant="outline"
            disabled={busy}
            onClick={() => act("test-all")}
          >
            {t("Test All")}
          </Button>
          <Button
            variant="outline"
            disabled={busy || query.isFetching}
            onClick={() => query.refetch()}
          >
            <RefreshCw className={query.isFetching ? "animate-spin" : ""} />
            {t("Refresh")}
          </Button>
        </div>
      </div>
      <NetworkList
        {...{ data, busy }}
        accept={(id, accepting) =>
          changeState(id, accepting ? "enabled" : "paused")
        }
        current={chain}
        // Moving between networks keeps the tab, so settings are easy to compare.
        open={(chain) => open(chain, tab)}
      />
      {network && (
        <section
          className="network-detail"
          aria-label={chainName(network.chain)}
        >
          <Button
            variant="ghost"
            size="sm"
            className="network-back"
            onClick={() => open()}
          >
            <ArrowLeft />
            {t("All Networks")}
          </Button>
          <div className="network-head">
            <NetworkIcon chain={network.chain} />
            <div>
              <h2>{chainName(network.chain)}</h2>
              <small>
                {t("Chain ID")} {network.chain}
              </small>
            </div>
            {network.starting ? (
              <small>{t("Starting")}</small>
            ) : (
              local && !network.disabled && <Badge status={chainState(local)} />
            )}
            <label className="pair">
              {t("Status")}
              <Choice
                label="Network Status"
                disabled={busy}
                value={
                  network.disabled
                    ? "disabled"
                    : network.accepting
                      ? "enabled"
                      : "paused"
                }
                options={statuses}
                format={(key) => t(statusLabels[key])}
                onChange={(state) => changeState(network.chain, state)}
              />
            </label>
          </div>
          {!network.accepting && (
            <div className="notice mb-4" role="status">
              <Info size={16} />
              <p>
                {t(
                  network.disabled
                    ? "This stops scanning, RPC checks and sweeps. When restarted, previously active networks catch up from the saved block. New networks start at the latest confirmed block."
                    : "This network takes no new payments. Addresses already issued are still watched, credited and swept.",
                )}
              </p>
            </div>
          )}
          {stats && (
            <dl className="network-stats">
              {stats.map(([label, value]) => (
                <div key={label}>
                  <dt>{t(String(label))}</dt>
                  <dd>{value}</dd>
                </div>
              ))}
            </dl>
          )}
          <Tabs.Root
            value={tab === "pending" ? "endpoints" : tab}
            onValueChange={(value) =>
              open(network.chain, value === "endpoints" ? undefined : value)
            }
          >
            <Tabs.List
              className="segments mb-5 w-fit max-w-full"
              aria-label={chainName(network.chain)}
            >
              <Tabs.Trigger value="endpoints">{t("Endpoints")}</Tabs.Trigger>
              <Tabs.Trigger value="assets">{t("Assets")}</Tabs.Trigger>
              <Tabs.Trigger value="settings">{t("Settings")}</Tabs.Trigger>
            </Tabs.List>
            <Tabs.Content value="endpoints">
              <Endpoints
                key={network.chain}
                network={network}
                busy={busy || network.disabled}
                act={act}
                nodes={data.nodes.filter((n) => n.chain === network.chain)}
                show={(label, node) => {
                  edit(node);
                  show(label);
                }}
              />
            </Tabs.Content>
            <Tabs.Content value="assets">{assets(network.chain)}</Tabs.Content>
            <Tabs.Content value="settings">
              <NetworkSettings
                key={network.chain}
                {...{ network, busy, act }}
              />
            </Tabs.Content>
          </Tabs.Root>
        </section>
      )}
      {modal && network && (
        <Modal title={modal} close={() => show("")}>
          {(modal === "Disable Network" || modal === "Pause Payments") &&
          disabling ? (
            <Confirm
              destructive={modal === "Disable Network"}
              label={modal === "Disable Network" ? "Disable" : "Pause Payments"}
              action={() =>
                act("network", {
                  chain: disabling,
                  accepting: false,
                  disabled: modal === "Disable Network",
                })
              }
              close={() => show("")}
            >
              <b>{chainName(disabling)}</b>
              <p>
                {t(
                  modal === "Disable Network"
                    ? "This stops scanning, RPC checks and sweeps. When restarted, previously active networks catch up from the saved block. New networks start at the latest confirmed block."
                    : "Customers can no longer choose this network. Addresses already issued are still watched, credited and swept.",
                )}
              </p>
            </Confirm>
          ) : modal === "Host Blocklist" ? (
            <HostBlocklist
              hosts={data.blocked_hosts}
              act={act}
              close={() => show("")}
            />
          ) : modal === "Lookup" ? (
            <Lookup chain={network.chain} />
          ) : modal === "Delete" && selected ? (
            <Confirm
              destructive
              label="Delete"
              action={() => act("remove", { ids: [selected.id] })}
              close={() => show("")}
            >
              <code>{selected.url}</code>
              <p>
                {t(
                  "RillPay stops using this endpoint. Make sure the network has another healthy one.",
                )}
              </p>
            </Confirm>
          ) : modal === "Details" && selected ? (
            <>
              <code>
                {selected.url}
                {/* The shown address is not the real one when it hides a key. */}
                {!selected.hidden_key && <Copy text={selected.url} />}
              </code>
              <DetailList className="border-t pt-3">
                {[
                  ["Provider", `${selected.provider} (${protocol(selected)})`],
                  ["Role", t(roleLabels[selected.role])],
                  [
                    "Capability",
                    selected.capabilities
                      .map((name) => t(title(name)))
                      .join(" / ") || "—",
                  ],
                  ["Updated", selected.checked ? date(selected.checked) : "—"],
                  [
                    "Failures",
                    selected.error
                      ? `${selected.failures} (${selected.error})`
                      : String(selected.failures),
                  ],
                  [
                    "Last Success",
                    selected.last_ok ? date(selected.last_ok) : "—",
                  ],
                  [
                    "Next Check",
                    selected.retry_at ? date(selected.retry_at) : "—",
                  ],
                ].map(([label, value]) => (
                  <DetailRow key={label} label={label}>
                    {value}
                  </DetailRow>
                ))}
              </DetailList>
            </>
          ) : (
            <EndpointForm
              key={selected?.id ?? "new"}
              {...{ network, selected, busy, act }}
              close={() => show("")}
            />
          )}
        </Modal>
      )}
    </div>
  );
}
