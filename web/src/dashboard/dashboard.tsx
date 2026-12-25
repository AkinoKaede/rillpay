import { ListSearch } from "./list-search";
import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Menu as Bars, Plus, FlaskConical, X } from "lucide-react";
import { useLiveQuery } from "@/lib/use-live-query";
import { useRoute, type DetailFilter } from "@/lib/use-route";
import { Orders } from "./orders";
import { Addresses } from "./addresses";
import { Payments } from "./payments";
import { Security } from "./security";
import { Sweeps } from "./sweeps";
import { Assets } from "./assets";
import { ExchangeRates } from "./exchange-rates";
import { WebhookDeliveries } from "./webhook-deliveries";
import { Settings } from "./settings/settings";
import { AdminDialog } from "./dialogs/dialogs";
import { toast } from "sonner";
import { Language } from "@/components/language";
import { Button } from "@/components/ui/button";
import { LoadingScreen } from "@/components/loading";
import { t } from "@/i18n";
import { api } from "@/lib/api";
import { defaultApplication, savedApplication } from "@/lib/application";
import { explain, report } from "@/lib/errors";
import type { Dashboard as Data, User } from "@/lib/types";
import { Overview } from "./overview/overview";
import { RpcManager } from "./rpc/rpc";
import { Sidebar } from "./sidebar";
export function Dashboard({ user, live }: { user: User; live: boolean }) {
  const owner = user.role === "owner";
  const canWrite = user.role !== "viewer";
  const home = user.application_id || defaultApplication;
  const [applicationId, setApplicationId] = useState(
    user.application_id || savedApplication(),
  );
  const [route, navigate] = useRoute();
  const { filter, cursor, tab: sweepTab } = route;
  const page =
    ["RPC", "Webhook Deliveries"].includes(route.page) && !owner
      ? "Dashboard"
      : route.page;
  // Addresses and deliveries have independent queries and cursors.
  const addresses = page === "Deposit Addresses";
  const deliveries = page === "Webhook Deliveries";
  const searchHint = {
    Orders: "Order ID or Reference",
    Deposits: "Account ID or Customer ID",
    Payments: "Transaction ID, Address or Order ID",
  }[page];
  const search = searchHint ? route.search : "";
  const feed = addresses || deliveries ? {} : filter;
  const from = addresses || deliveries ? "" : cursor;
  useEffect(() => {
    document.title = t(page) + " | RillPay";
  }, [page]);
  const [drawer, setDrawer] = useState(false);
  const [modal, show] = useState("");
  const [fiat, setFiat] = useState("USD");
  const [result, setResult] = useState<Record<string, string>>({});
  useLiveQuery("overview", applicationId);
  const query = useQuery({
    queryKey: ["overview", applicationId, from, page, feed, search],
    queryFn: () =>
      api<Data>("overview", {
        application_id: applicationId,
        cursor: from,
        filter: feed,
        search,
        search_payments: page === "Payments",
        include_prices: page === "Exchange Rates",
        kind: page === "Deposits" ? "deposit" : "payment",
      }),
    // Keep the shell on screen while a page, filter or cursor loads.
    placeholderData: (previous, last) =>
      last?.queryKey[1] === applicationId ? previous : undefined,
    refetchInterval: 30000,
  });
  const data = query.data;
  const go = (target: string, details: DetailFilter = {}, tab = "pending") => {
    navigate({ page: target, filter: details, tab });
    setDrawer(false);
  };
  const filtered = Object.keys(feed).length > 0;
  const paginate = (next: string) =>
    navigate({ page, filter, search, cursor: next });
  function select(id: string) {
    localStorage.setItem("application_id", id);
    setApplicationId(id);
    navigate({ page, tab: sweepTab });
  }
  async function act(
    op: string,
    payload: Record<string, unknown> = {},
    display = false,
  ) {
    try {
      const answer = await api(op, {
        application_id: applicationId,
        ...payload,
      });
      show("");
      if (op === "applications") select(answer.id);
      if (op === "rate") setFiat(String(payload.fiat).toUpperCase());
      if (display) {
        setResult(answer);
        show(op === "invite" ? "Invite Link" : "Credentials");
      } else toast.success(t(op === "sweep" ? "Submitted" : "Saved"));
      await query.refetch();
    } catch (e) {
      report(e);
    }
  }
  if (!data)
    return query.error ? (
      <main className="empty">
        <span role="alert">{explain(query.error)}</span>
        <Button onClick={() => query.refetch()}>{t("Retry")}</Button>
        {applicationId !== home && (
          <Button variant="outline" onClick={() => select(home)}>
            {t("Switch to Default Application")}
          </Button>
        )}
      </main>
    ) : (
      <LoadingScreen />
    );
  const current = data.applications.find(
    (application) => application.id === applicationId,
  )!;
  const deposit = page === "Deposits";
  // The server rejects these actions while the application is disabled.
  const canAct = canWrite && current.enabled;
  const signOut = () =>
    api("auth-logout")
      .then(() => location.reload())
      .catch(report);
  return (
    <main className="layout">
      {drawer && (
        <button
          className="shade"
          aria-label={t("Close")}
          onClick={() => setDrawer(false)}
        />
      )}
      <Sidebar
        {...{
          drawer,
          page,
          user,
          applicationId,
          data,
          select,
          go,
          show,
          signOut,
        }}
      />
      <section className="workspace">
        <header>
          <Button
            className="mobile"
            aria-label={t("Menu")}
            variant="ghost"
            size="icon"
            onClick={() => setDrawer(true)}
          >
            <Bars />
          </Button>
          <div className="eyebrow">
            {!live && (
              <>
                <FlaskConical size={14} />
                {t("Local Testnet")}
              </>
            )}
          </div>
          <Language />
        </header>
        <article aria-busy={query.isPlaceholderData}>
          <div className="heading">
            <h1>{t(page)}</h1>
            {page === "Assets" && owner && (
              <Button onClick={() => show("Add Asset")}>
                <Plus />
                {t("Add")}
              </Button>
            )}
            {page === "Exchange Rates" && owner && (
              <Button
                onClick={() => {
                  setResult({ fiat, mode: data.config.mode });
                  show("Add Rate");
                }}
              >
                <Plus />
                {t("Add")}
              </Button>
            )}
          </div>
          {query.error && (
            <div className="notice mb-4" role="alert">
              {explain(query.error)}
            </div>
          )}
          {filtered && (
            <Button
              variant="outline"
              className="mb-3"
              title={t("Clear Filter")}
              onClick={() => navigate({ page, search })}
            >
              {filter.id ||
                [
                  filter.status &&
                    t(filter.status[0].toUpperCase() + filter.status.slice(1)),
                  filter.start && new Date(filter.start).toLocaleDateString(),
                  filter.end &&
                    new Date(Date.parse(filter.end) - 1).toLocaleDateString(),
                ]
                  .filter(Boolean)
                  .join(", ")}
              <X aria-label={t("Clear Filter")} />
            </Button>
          )}
          {searchHint && (
            <ListSearch
              key={applicationId + ":" + page}
              search={search}
              hint={searchHint}
              navigate={(value) =>
                navigate({
                  page,
                  filter: { ...filter, id: undefined },
                  search: value,
                })
              }
            />
          )}
          {page === "Dashboard" && (
            <Overview
              key={applicationId}
              applicationId={applicationId}
              owner={owner}
              go={go}
              openFees={() => go("Sweeps", {}, "fees")}
            />
          )}
          {owner && page === "RPC" && <RpcManager />}
          {(page === "Orders" || deposit) && (
            <Orders
              {...{
                data,
                deposit,
                canWrite: canAct,
                cursor,
                filtered: filtered || !!search,
                paginate,
                show,
                setResult,
                openDeliveries: owner
                  ? (id: string) => go("Webhook Deliveries", { id })
                  : undefined,
                openAddresses: (id: string) => go("Deposit Addresses", { id }),
              }}
            />
          )}
          {deliveries && owner && (
            <WebhookDeliveries
              key={applicationId}
              applicationId={applicationId}
              canWrite={canAct}
              cursor={cursor}
              search={filter.id ?? ""}
              navigate={(id, next) =>
                navigate({ page, filter: { id }, cursor: next })
              }
            />
          )}
          {addresses && (
            <Addresses
              {...{ data, applicationId, cursor, act }}
              canWrite={canAct}
              search={filter.id ?? ""}
              navigate={(id, next) =>
                navigate({ page, filter: { id }, cursor: next })
              }
            />
          )}
          {page === "Payments" && (
            <Payments data={data} filtered={filtered || !!search} />
          )}
          {page === "Sweeps" && (
            <Sweeps
              {...{ data, owner, act }}
              canWrite={canAct}
              tab={sweepTab}
              setTab={(tab) => navigate({ page, tab })}
            />
          )}
          {page === "Assets" && (
            <Assets {...{ data, owner, act, show, setResult }} />
          )}
          {page === "Exchange Rates" && (
            <ExchangeRates
              {...{ data, owner, act, show, setResult, fiat, setFiat }}
            />
          )}
          {page === "Settings" && (
            <Settings {...{ current, owner, act, show }} />
          )}
          {page === "Security" && <Security user={user} />}
        </article>
      </section>
      {modal && (
        <AdminDialog
          key={modal}
          {...{ modal, result, act, show }}
          networks={data.networks}
        />
      )}
    </main>
  );
}
