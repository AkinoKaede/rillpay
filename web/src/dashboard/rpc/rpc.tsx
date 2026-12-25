import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, Plus, RefreshCw } from "lucide-react";
import { toast } from "sonner";
import { Copy } from "@/components/address";
import { chainName } from "@/components/asset-icon";
import { Confirm, Modal } from "@/components/modal";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { LoadingRows } from "@/components/loading";
import { date, t } from "@/i18n";
import { api } from "@/lib/api";
import { explain, report } from "@/lib/errors";
import { ConfirmationSettings } from "./confirmation-settings";
import { EndpointForm } from "./endpoint-form";
import { Endpoints } from "./endpoints";
import { Lookup } from "./lookup";
import { Networks } from "./networks";
import {
  health,
  modeLabels,
  protocol,
  type Inventory,
  type Node,
  type Payload,
} from "./node";

export function RpcManager() {
  const [chain, select] = useState<number>();
  const [search, setSearch] = useState("");
  const [modal, show] = useState("");
  const [selected, edit] = useState<Node>();
  const [busy, setBusy] = useState(false);
  const query = useQuery({
    queryKey: ["rpc"],
    queryFn: () => api<Inventory>("rpc-nodes"),
    refetchInterval: (q) =>
      q.state.data?.nodes.some((n) => n.requested) ? 3000 : 30000,
  });
  const data = query.data;
  if (!data)
    return query.error ? (
      <p role="status">{explain(query.error)}</p>
    ) : (
      <LoadingRows />
    );
  const network = data.networks.find((n) => n.chain === chain);
  const hint = t(network ? "Provider or URL" : "Network or Chain ID");
  const term = search.trim().toLowerCase();
  function change(id?: number) {
    select(id);
    setSearch("");
  }
  async function act(op: string, payload: Payload = {}) {
    setBusy(true);
    try {
      const response = await api<{ count: number }>("rpc-" + op, {
        chain,
        ...payload,
      });
      toast.success(
        t(op === "test" ? "Testing" : "Saved") + ": " + response.count,
      );
      show("");
      await query.refetch();
      return true;
    } catch (e) {
      report(e);
      return false;
    } finally {
      setBusy(false);
    }
  }
  const all = data.nodes.filter((n) => !chain || n.chain === chain);
  const good = all.filter((n) => health(n) === "healthy");
  const stats = [
    ["Candidates", all.length],
    ["Healthy", good.length],
    ["Providers", new Set(all.map((n) => n.provider)).size],
    [
      "HTTPS / WSS",
      all.filter((n) => protocol(n) === "HTTPS").length +
        " / " +
        all.filter((n) => protocol(n) === "WSS").length,
    ],
  ];
  return (
    <>
      <div className="toolbar">
        {chain && (
          <Button variant="ghost" onClick={() => change()}>
            <ArrowLeft />
            {chainName(chain)}
          </Button>
        )}
        <Input
          type="search"
          aria-label={hint}
          placeholder={hint}
          spellCheck={false}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
        <Button
          variant="outline"
          disabled={busy}
          onClick={() => query.refetch()}
        >
          <RefreshCw />
          {t("Refresh")}
        </Button>
        {chain && (
          <>
            <Button
              variant="outline"
              disabled={busy}
              onClick={() => show("Confirmations")}
            >
              {t("Confirmations")}:{" "}
              {network?.mode === "confirmations"
                ? network.depth
                : network && t(modeLabels[network.mode])}
            </Button>
            <Button
              variant="outline"
              disabled={busy}
              onClick={() => act("discover")}
            >
              {t("Discover")}
            </Button>
            <Button variant="outline" onClick={() => show("Lookup")}>
              {t("Diagnose")}
            </Button>
            <Button
              onClick={() => {
                edit(undefined);
                show("Add / Import");
              }}
            >
              <Plus />
              {t("Add")}
            </Button>
          </>
        )}
      </div>
      <div className="metrics">
        {stats.map(([k, v]) => (
          <div className="panel" key={k}>
            <span>{t(String(k))}</span>
            <strong>{v}</strong>
          </div>
        ))}
      </div>
      {network ? (
        <Endpoints
          key={network.chain}
          {...{ network, busy, act }}
          search={term}
          nodes={all}
          show={(label, node) => {
            edit(node);
            show(label);
          }}
        />
      ) : (
        <Networks data={data} search={term.replace(/^#/, "")} open={change} />
      )}
      {modal && (
        <Modal title={modal} close={() => show("")}>
          {modal === "Confirmations" && network ? (
            <ConfirmationSettings
              network={network}
              busy={busy}
              save={(values) => act("confirmations", values)}
            />
          ) : modal === "Lookup" && chain ? (
            <Lookup chain={chain} />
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
                <Copy text={selected.url} />
              </code>
              <div>
                {selected.provider} ({protocol(selected)})
              </div>
              <p>
                {t("Failures")}: {selected.failures} {selected.error}
              </p>
              <p>
                {t("Last Success")}:{" "}
                {selected.last_ok ? date(selected.last_ok) : "—"}
              </p>
              <p>
                {t("Next Check")}:{" "}
                {selected.retry_at ? date(selected.retry_at) : "—"}
              </p>
            </>
          ) : (
            <EndpointForm {...{ selected, busy, act }} />
          )}
        </Modal>
      )}
    </>
  );
}
