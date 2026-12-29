import { LoadingRows } from "@/components/loading";
import { can } from "@/lib/permissions";
import type { Dashboard, User } from "@/lib/types";
import type { DetailFilter } from "@/lib/use-route";
import { AuditEvents } from "./access/audit-events";
import { Roles } from "./access/roles";
import { Users } from "./access/users";
import type { Act } from "./act";
import { Addresses } from "./addresses";
import { Assets } from "./assets";
import { ExchangeRates } from "./exchange-rates";
import { Orders } from "./orders";
import { Overview } from "./overview/overview";
import { Payments } from "./payments";
import { NetworkManager } from "./rpc/network-manager";
import { Security } from "./security";
import { Settings } from "./settings/settings";
import { Sweeps } from "./sweeps";
import type { Scope } from "./webhook-deliveries";

type Navigate = (target: {
  page: string;
  filter?: DetailFilter;
  search?: string;
  cursor?: string;
  pageNumber?: number;
  tab?: string;
  chain?: number;
}) => void;

export function WorkspaceContent({
  page,
  user,
  activeApp,
  applicationId,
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
}: {
  page: string;
  user: User;
  activeApp: boolean;
  applicationId: string;
  data: Dashboard;
  current: Dashboard["applications"][number] | undefined;
  cursor: string;
  pageNumber: number;
  tab: string;
  chain: number | undefined;
  filter: DetailFilter;
  filtered: boolean;
  search: string;
  fiat: string;
  setFiat: (value: string) => void;
  isPlaceholderData: boolean;
  sectionLoading: boolean;
  navigate: Navigate;
  go: (target: string, details?: DetailFilter, tab?: string) => void;
  paginate: (next: string) => void;
  goPage: (nextPage: number) => void;
  act: Act;
  show: (modal: string) => void;
  setResult: (value: Record<string, string>) => void;
  setWebhooks: (scope: Scope | undefined) => void;
  openCheckout: (token: string) => void;
  openOrder: (id: string) => void;
  openPayments: (id: string) => void;
  openWebhooks: ((search: string) => void) | undefined;
  refetch: () => Promise<void>;
}) {
  if (sectionLoading) {
    return <LoadingRows />;
  }

  const deposit = page === "Deposits";
  const addresses = page === "Deposit Addresses";
  const canOrdersWrite = activeApp && can(user, "orders", "write");
  const canDepositsWrite = activeApp && can(user, "deposits", "write");
  const canPaymentsReview =
    activeApp && can(user, "payments", "review") && !isPlaceholderData;
  const canSweepsRead = can(user, "sweeps", "read");
  const canSweepsWrite = activeApp && can(user, "sweeps", "write");
  const canSweepsSettings = can(user, "sweeps", "settings");
  const canRatesWrite = can(user, "rates", "write");
  const canAssetsWrite = can(user, "assets", "write");
  const canNetworksRead = can(user, "networks", "read");
  const canWebhooksRead = can(user, "webhooks", "read");
  const canAppsWrite = can(user, "applications", "write");

  return (
    <>
      {page === "Dashboard" && (
        <Overview
          key={applicationId}
          applicationId={applicationId}
          canWebhooks={canWebhooksRead}
          canNetworks={canNetworksRead}
          canSweepSettings={canSweepsSettings}
          go={go}
          openFees={() => go("Sweeps", {}, "fees")}
          openWebhooks={() => setWebhooks({ status: "dead" })}
          openNetwork={(nextChain) =>
            navigate({ page: "Networks", chain: nextChain })
          }
        />
      )}
      {canNetworksRead && page === "Networks" && (
        <NetworkManager
          chain={chain}
          tab={tab}
          open={(nextChain, nextTab) =>
            navigate({ page, chain: nextChain, tab: nextTab })
          }
          changed={refetch}
          assets={(nextChain) => (
            <Assets
              key={nextChain}
              {...{
                data,
                owner: canAssetsWrite,
                act,
                show,
                setResult,
                chain: nextChain,
              }}
            />
          )}
        />
      )}
      {(page === "Orders" || deposit) && (
        <Orders
          {...{
            data,
            applicationId,
            deposit,
            canWrite: deposit ? canDepositsWrite : canOrdersWrite,
            cursor,
            busy: isPlaceholderData,
            filtered: filtered || !!search,
            paginate,
            onPage: goPage,
            show,
            setResult,
            openCheckout,
            openPayments,
            openWebhooks,
            openAddresses: (id: string) => go("Deposit Addresses", { id }),
          }}
        />
      )}
      {addresses && (
        <Addresses
          {...{
            data,
            applicationId,
            cursor,
            pageNumber,
            act,
            openOrder,
            openPayments,
          }}
          canWrite={canDepositsWrite}
          search={filter.id ?? ""}
          navigate={(id, opts) =>
            navigate({
              page,
              filter: { id },
              cursor: opts?.cursor,
              pageNumber: opts?.pageNumber,
            })
          }
        />
      )}
      {page === "Payments" && (
        <Payments
          key={applicationId}
          {...{
            data,
            cursor,
            busy: isPlaceholderData,
            paginate,
            onPage: goPage,
            openOrder,
            openWebhooks,
            applicationId,
          }}
          canReview={canPaymentsReview}
          filtered={filtered || !!search}
        />
      )}
      {page === "Sweeps" && (
        <Sweeps
          {...{ data, act }}
          canRead={canSweepsRead}
          canSettings={canSweepsSettings}
          canWrite={canSweepsWrite}
          tab={tab}
          setTab={(nextTab) => navigate({ page, tab: nextTab })}
        />
      )}
      {page === "Exchange Rates" && (
        <ExchangeRates
          {...{
            data,
            owner: canRatesWrite,
            act,
            show,
            setResult,
            fiat,
            setFiat,
          }}
        />
      )}
      {page === "Users" && (
        <Users user={user} applications={data.applications} />
      )}
      {page === "Roles" && <Roles user={user} />}
      {page === "Audit Events" && <AuditEvents />}
      {page === "Settings" && current && (
        <Settings {...{ current, canWrite: canAppsWrite, act, show }} />
      )}
      {page === "Security" && <Security user={user} />}
    </>
  );
}
