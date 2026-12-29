import { ListSearch } from "./list-search";
import { useEffect, useState } from "react";
import { Menu as Bars, Plus, FlaskConical, X } from "lucide-react";
import { chainName } from "@/components/asset-icon";
import { useLiveQuery } from "@/lib/use-live-query";
import { useRoute, type DetailFilter } from "@/lib/use-route";
import { useTitle } from "@/lib/use-title";
import { WebhookDeliveries, type Scope } from "./webhook-deliveries";
import { AdminDialog } from "./dialogs/dialogs";
import { toast } from "sonner";
import { ErrorState } from "@/components/error-state";
import { Language } from "@/components/language";
import { ThemeToggle } from "@/components/theme-toggle";
import { Button } from "@/components/ui/button";
import { LoadingScreen } from "@/components/loading";
import { t } from "@/i18n";
import { api } from "@/lib/api";
import { defaultApplication, savedApplication } from "@/lib/application";
import { explain, report } from "@/lib/errors";
import { can, canReadPage, firstPermittedPage } from "@/lib/permissions";
import { supportedStatus } from "./list-status";
import { outcome } from "./outcome";
import { StatusTabs } from "./status-tabs";
import type { User } from "@/lib/types";
import { Sidebar } from "./sidebar";
import { useDashboardData } from "./use-dashboard-data";
import { WorkspaceContent } from "./workspace-content";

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

export function Dashboard({
  user,
  live,
  onSignOut,
  openCheckout,
}: {
  user: User;
  live: boolean;
  onSignOut: () => Promise<void>;
  openCheckout: (token: string) => void;
}) {
  const canRatesWrite = can(user, "rates", "write");
  const canAppsWrite = can(user, "applications", "write");
  const canWebhooksRead = can(user, "webhooks", "read");
  const canWebhooksWrite = can(user, "webhooks", "write");
  const canSweepSettings = can(user, "sweeps", "settings");
  const appIds = user.application_ids ?? [];
  const home = user.all_applications
    ? defaultApplication
    : (appIds[0] ?? defaultApplication);
  const [applicationId, setApplicationId] = useState(() => {
    const saved = savedApplication();
    if (user.all_applications) return saved;
    if (appIds.includes(saved)) return saved;
    return appIds[0] ?? defaultApplication;
  });
  const [route, setRoute] = useRoute();
  const { cursor, pageNumber, tab, chain } = route;
  const page = canReadPage(user, route.page)
    ? route.page
    : firstPermittedPage(user);
  const [animatePage, setAnimatePage] = useState(false);
  const navigate: typeof setRoute = (target) => {
    if (target.page !== page) setAnimatePage(true);
    setRoute(target);
  };
  const status = supportedStatus(page, route.filter.status);
  const filter = { ...route.filter, status };
  // Addresses have their own query and pagination.
  const addresses = page === "Deposit Addresses";
  const searchHint = {
    Orders: "Order ID or Reference",
    Deposits: "Account ID or Customer ID",
    Payments: "Transaction ID, Address or Order ID",
  }[page];
  const search = searchHint ? route.search : "";
  const feed: DetailFilter = addresses ? {} : filter;
  const from = addresses ? "" : cursor;
  const currentPage = addresses ? 1 : pageNumber;

  const sectionTab =
    page === "Sweeps" && canSweepSettings
      ? { fees: "Fee Wallets", policy: "Settings" }[tab]
      : page === "Networks"
        ? { assets: "Assets", settings: "Settings" }[tab]
        : undefined;
  const network = page === "Networks" && chain ? chainName(chain) : undefined;
  useTitle([sectionTab && t(sectionTab), network, t(page)]);

  const [drawer, setDrawer] = useState(false);
  const [signingOut, setSigningOut] = useState(false);
  useEffect(() => {
    if (!drawer) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setDrawer(false);
    };
    addEventListener("keydown", onKeyDown);
    return () => removeEventListener("keydown", onKeyDown);
  }, [drawer]);

  const [modal, show] = useState("");
  const [webhooks, setWebhooks] = useState<Scope>();
  const [fiat, setFiat] = useState("USD");
  const [result, setResult] = useState<Record<string, string>>({});

  useLiveQuery("overview", applicationId);
  const { data, error, isPlaceholderData, sectionLoading, refetch } =
    useDashboardData({
      applicationId,
      page,
      cursor: from,
      pageNumber: currentPage,
      filter: feed,
      search,
    });

  const go = (
    target: string,
    details: DetailFilter = {},
    nextTab = "pending",
  ) => {
    navigate({ page: target, filter: details, tab: nextTab });
    setDrawer(false);
  };
  const filtered = Object.values(feed).some(Boolean);
  const narrowed = !!(feed.id || feed.start || feed.end);
  const paginate = (next: string) =>
    navigate({ page, filter, search, cursor: next });
  const goPage = (nextPage: number) =>
    navigate({ page, filter, search, pageNumber: nextPage });
  // The prefix says which list holds the ID.
  const openOrder = (id: string) =>
    go(id.startsWith("dep") ? "Deposits" : "Orders", { id });
  const openPayments = (id: string) => go("Payments", { id });
  const openWebhooks = canWebhooksRead
    ? (target: string) => setWebhooks({ search: target })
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
        show("Credentials");
      } else if (answer?.deferred) {
        // Accepted, but nothing was sent.
        toast.error(explain(new Error(answer.reason)));
      } else if (op === "sweep" && typeof answer?.swept === "number") {
        const swept: number = answer.swept;
        const failedList: { ids?: string[] }[] = Array.isArray(answer?.failed)
          ? answer.failed
          : [];
        if (failedList.length > 0) {
          const failed = failedList.reduce(
            (sum, item) => sum + (item.ids?.length ?? 1),
            0,
          );
          toast.warning(
            t("Swept {swept} balances ({failed} failed).", { swept, failed }),
          );
        } else {
          toast.success(
            t(
              swept === 1
                ? "Swept {swept} balance."
                : "Swept {swept} balances.",
              { swept },
            ),
          );
        }
      } else toast.success(t(outcome(op, payload)));
      await refetch();
    } catch (e) {
      report(e);
    }
  }

  if (!data)
    return error ? (
      <ErrorState as="main" error={error} retry={() => void refetch()}>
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
      </ErrorState>
    ) : (
      <LoadingScreen />
    );

  const current =
    data.applications.find((application) => application.id === applicationId) ??
    data.applications[0];
  // The server rejects these actions while the application is disabled.
  const activeApp = !!current?.enabled;
  const signOut = async () => {
    if (signingOut) return;
    setSigningOut(true);
    try {
      await onSignOut();
    } catch (e) {
      report(e);
    } finally {
      setSigningOut(false);
    }
  };

  return (
    <main className="layout">
      <button
        type="button"
        className={drawer ? "shade shown" : "shade"}
        tabIndex={drawer ? 0 : -1}
        aria-hidden={!drawer}
        aria-label={t("Close")}
        onClick={() => setDrawer(false)}
      />
      <Sidebar
        {...{
          drawer,
          page,
          user,
          applicationId: current?.id ?? applicationId,
          data,
          select,
          go,
          show,
          signOut,
          signingOut,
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
          <div className="actions">
            <ThemeToggle />
            <Language />
          </div>
        </header>
        <article aria-busy={isPlaceholderData || sectionLoading}>
          <div key={page} className={animatePage ? "page-enter" : undefined}>
            <div className="heading">
              <h1>{t(page)}</h1>
              {page === "Exchange Rates" && canRatesWrite && (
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
            {error && (
              <div className="notice mb-4" role="alert">
                {explain(error)}
              </div>
            )}
            {current && !current.enabled && scoped.includes(page) && (
              <div className="notice mb-4" role="status">
                <span>
                  {t(
                    "This application is disabled. Its API, payment pages and the actions here are stopped.",
                  )}
                </span>
                {canAppsWrite && (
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
            {searchHint && (
              <StatusTabs
                page={page}
                status={status}
                counts={sectionLoading ? undefined : data.counts}
                onChange={(value) =>
                  navigate({
                    page,
                    filter: { ...filter, status: value },
                    search,
                  })
                }
              />
            )}
            {narrowed && (
              <div className="active-filters">
                <button
                  type="button"
                  className="filter-chip"
                  title={t("Clear Filter")}
                  onClick={() => navigate({ page, search, filter: { status } })}
                >
                  <span>
                    {filter.id ||
                      [
                        filter.start &&
                          new Date(filter.start).toLocaleDateString(),
                        filter.end &&
                          new Date(
                            Date.parse(filter.end) - 1,
                          ).toLocaleDateString(),
                      ]
                        .filter(Boolean)
                        .join(" – ")}
                  </span>
                  <X aria-label={t("Clear Filter")} />
                </button>
              </div>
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
            <WorkspaceContent
              {...{
                page,
                user,
                activeApp,
                applicationId: current?.id ?? applicationId,
                data,
                current,
                cursor,
                pageNumber,
                tab,
                chain,
                filter,
                filtered,
                search,
                fiat,
                setFiat,
                isPlaceholderData,
                sectionLoading,
                navigate,
                go,
                paginate,
                goPage,
                act,
                show,
                setResult,
                setWebhooks,
                openCheckout,
                openOrder,
                openPayments,
                openWebhooks,
                refetch,
              }}
            />
          </div>
        </article>
      </section>
      {webhooks && (
        <WebhookDeliveries
          {...{ applicationId: current?.id ?? applicationId, openOrder }}
          scope={webhooks}
          canWrite={canWebhooksWrite && activeApp}
          close={() => setWebhooks(undefined)}
        />
      )}
      {modal && (
        <AdminDialog
          key={modal}
          {...{ modal, result, act, show }}
          networks={data.networks}
          application={current?.name ?? ""}
        />
      )}
    </main>
  );
}
