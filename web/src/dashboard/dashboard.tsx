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
import { WebhookDeliveries, type Scope } from "./webhook-deliveries";
import { Settings } from "./settings/settings";
import { AdminDialog } from "./dialogs/dialogs";
import { toast } from "sonner";
import { Language } from "@/components/language";
import { renameNetworks } from "@/components/asset-icon";
import { Button } from "@/components/ui/button";
import { LoadingScreen } from "@/components/loading";
import { t } from "@/i18n";
import { api } from "@/lib/api";
import { defaultApplication, savedApplication } from "@/lib/application";
import { explain, report } from "@/lib/errors";
import { supportedStatus } from "./list-status";
import { outcome } from "./outcome";
import { StatusFilter } from "./status-filter";
import type { Dashboard as Data, User } from "@/lib/types";
import { Overview } from "./overview/overview";
import { NetworkManager } from "./rpc/network-manager";
import { Sidebar } from "./sidebar";
// Pages that stop doing anything while the application is disabled.
const scoped = [
  "Dashboard",
  "Orders",
  "Deposits",
  "Deposit Addresses",
  "Payments",
  "Sweeps",
];
const shared = ["Exchange Rates", "Networks"];

export function Dashboard({ user, live }: { user: User; live: boolean }) {
  const owner = user.role === "owner";
  const canWrite = user.role !== "viewer";
  const home = user.application_id || defaultApplication;
  const [applicationId, setApplicationId] = useState(
    user.application_id || savedApplication(),
  );
  const [route, navigate] = useRoute();
  const { cursor, tab, chain } = route;
  const page = route.page === "Networks" && !owner ? "Dashboard" : route.page;
  const status = supportedStatus(page, route.filter.status);
  const filter = { ...route.filter, status };
  // Addresses have their own query and cursor.
  const addresses = page === "Deposit Addresses";
  const searchHint = {
    Orders: "Order ID or Reference",
    Deposits: "Account ID or Customer ID",
    Payments: "Transaction ID, Address or Order ID",
  }[page];
  const search = searchHint ? route.search : "";
  const feed: DetailFilter = addresses ? {} : filter;
  const from = addresses ? "" : cursor;
  useEffect(() => {
    document.title = t(page) + " | RillPay";
  }, [page]);
  const [drawer, setDrawer] = useState(false);
  const [modal, show] = useState("");
  const [webhooks, setWebhooks] = useState<Scope>();
  const [fiat, setFiat] = useState("USD");
  const [result, setResult] = useState<Record<string, string>>({});
  useLiveQuery("overview", applicationId);
  const query = useQuery({
    queryKey: ["overview", applicationId, from, page, feed, search],
    queryFn: async () => {
      const data = await api<Data>("overview", {
        application_id: applicationId,
        cursor: from,
        filter: feed,
        search,
        search_payments: page === "Payments",
        include_prices: page === "Exchange Rates",
        kind: page === "Deposits" ? "deposit" : "payment",
      });
      renameNetworks(data.network_settings);
      return data;
    },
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
  const filtered = Object.values(feed).some(Boolean);
  const narrowed = !!(feed.id || feed.start || feed.end);
  const paginate = (next: string) =>
    navigate({ page, filter, search, cursor: next });
  // The prefix says which list holds the ID.
  const openOrder = (id: string) =>
    go(id.startsWith("dep") ? "Deposits" : "Orders", { id });
  const openPayments = (id: string) => go("Payments", { id });
  const openWebhooks = owner
    ? (search: string) => setWebhooks({ search })
    : undefined;
  function select(id: string, target = page) {
    localStorage.setItem("application_id", id);
    setApplicationId(id);
    navigate({ page: target, tab, chain });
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
      if (op === "applications") select(answer.id, "Settings");
      if (op === "rate") setFiat(String(payload.fiat).toUpperCase());
      if (display) {
        setResult(answer);
        show(op === "invite" ? "Invite Link" : "Credentials");
      } else if (answer?.deferred) {
        // Accepted, but nothing was sent.
        toast.error(explain(new Error(answer.reason)));
      } else toast.success(t(outcome(op, payload)));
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
        {(filtered || search || cursor) && (
          <Button variant="outline" onClick={() => navigate({ page })}>
            {t("Clear Filter")}
          </Button>
        )}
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
          {!current.enabled && scoped.includes(page) && (
            <div className="notice mb-4" role="status">
              <span>
                {t(
                  "This application is disabled. Its API, payment pages and the actions here are stopped.",
                )}
              </span>
              {owner && (
                <Button
                  variant="outline"
                  size="sm"
                  className="ml-auto"
                  onClick={() => act("settings", { enabled: true })}
                >
                  {t("Enable")}
                </Button>
              )}
            </div>
          )}
          {shared.includes(page) && data.applications.length > 1 && (
            <p className="footnote">{t("Shared by all applications.")}</p>
          )}
          {narrowed && (
            <Button
              variant="outline"
              className="mb-3"
              title={t("Clear Filter")}
              onClick={() => navigate({ page, search, filter: { status } })}
            >
              {filter.id ||
                [
                  filter.start && new Date(filter.start).toLocaleDateString(),
                  filter.end &&
                    new Date(Date.parse(filter.end) - 1).toLocaleDateString(),
                ]
                  .filter(Boolean)
                  .join(" – ")}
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
            >
              <StatusFilter
                page={page}
                status={status}
                onChange={(value) =>
                  navigate({
                    page,
                    filter: { ...filter, status: value },
                    search,
                  })
                }
              />
            </ListSearch>
          )}
          {page === "Dashboard" && (
            <Overview
              key={applicationId}
              applicationId={applicationId}
              owner={owner}
              go={go}
              openFees={() => go("Sweeps", {}, "fees")}
              openWebhooks={() => setWebhooks({ status: "dead" })}
              openNetwork={(chain) => navigate({ page: "Networks", chain })}
            />
          )}
          {owner && page === "Networks" && (
            <NetworkManager
              chain={chain}
              tab={tab}
              open={(chain, tab) => navigate({ page, chain, tab })}
              changed={() => query.refetch()}
              assets={(chain) => (
                <Assets
                  key={chain}
                  {...{ data, owner, act, show, setResult, chain }}
                />
              )}
            />
          )}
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
                openPayments,
                openWebhooks,
                openAddresses: (id: string) => go("Deposit Addresses", { id }),
              }}
            />
          )}
          {addresses && (
            <Addresses
              {...{ data, applicationId, cursor, act, openOrder, openPayments }}
              canWrite={canAct}
              search={filter.id ?? ""}
              navigate={(id, next) =>
                navigate({ page, filter: { id }, cursor: next })
              }
            />
          )}
          {page === "Payments" && (
            <Payments
              key={applicationId}
              {...{
                data,
                cursor,
                paginate,
                openOrder,
                openWebhooks,
                applicationId,
              }}
              canReview={owner && canAct && !query.isPlaceholderData}
              filtered={filtered || !!search}
            />
          )}
          {page === "Sweeps" && (
            <Sweeps
              {...{ data, owner, act, openOrder }}
              canWrite={canAct}
              tab={tab}
              setTab={(tab) => navigate({ page, tab })}
            />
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
      {webhooks && (
        <WebhookDeliveries
          {...{ applicationId, openOrder }}
          scope={webhooks}
          canWrite={canAct}
          close={() => setWebhooks(undefined)}
        />
      )}
      {modal && (
        <AdminDialog
          key={modal}
          {...{ modal, result, act, show }}
          networks={data.networks}
          application={current.name}
        />
      )}
    </main>
  );
}
