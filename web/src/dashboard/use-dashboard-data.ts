import { useQuery } from "@tanstack/react-query";
import { renameNetworks } from "@/components/asset-icon";
import { api } from "@/lib/api";
import type { Dashboard } from "@/lib/types";
import type { DetailFilter } from "@/lib/use-route";

type OverviewSection = "orders" | "payments" | "balances" | "rates";

type OverviewPayload = Pick<
  Dashboard,
  | "applications"
  | "assets"
  | "config"
  | "chains"
  | "networks"
  | "network_settings"
  | "network"
> &
  Partial<
    Pick<
      Dashboard,
      | "active_networks"
      | "orders"
      | "transfers"
      | "next"
      | "pagination"
      | "counts"
      | "balances"
      | "rates"
      | "market"
    >
  >;

function sectionForPage(page: string): OverviewSection | null {
  switch (page) {
    case "Orders":
    case "Deposits":
      return "orders";
    case "Payments":
      return "payments";
    case "Sweeps":
      return "balances";
    case "Exchange Rates":
      return "rates";
    default:
      return null;
  }
}

export function useDashboardData({
  applicationId,
  page,
  cursor,
  pageNumber,
  filter,
  search,
}: {
  applicationId: string;
  page: string;
  cursor: string;
  pageNumber: number;
  filter: DetailFilter;
  search: string;
}) {
  const section = sectionForPage(page);
  const kind =
    section === "orders" ? (page === "Deposits" ? "deposit" : "payment") : null;
  const paged = section === "orders" || section === "payments";

  const query = useQuery({
    queryKey: [
      "overview",
      applicationId,
      section,
      kind,
      paged ? cursor : "",
      paged ? pageNumber : 1,
      paged ? filter : null,
      paged ? search : "",
    ],
    queryFn: async () => {
      const payload: Record<string, unknown> = {
        application_id: applicationId,
        sections: section ? ["workspace", section] : ["workspace"],
      };
      if (section === "orders") {
        payload.kind = kind;
        payload.cursor = cursor;
        if (!cursor) payload.page = pageNumber;
        payload.filter = filter;
        payload.search = search;
      } else if (section === "payments") {
        payload.cursor = cursor;
        if (!cursor) payload.page = pageNumber;
        payload.filter = filter;
        payload.search = search;
        payload.search_payments = true;
      } else if (section === "rates") {
        payload.include_prices = true;
      }
      const raw = await api<OverviewPayload>("overview", payload);
      renameNetworks(raw.network_settings);
      const data: Dashboard = {
        ...raw,
        active_networks: raw.active_networks ?? raw.networks,
        orders: raw.orders ?? [],
        transfers: raw.transfers ?? [],
        next: raw.next ?? null,
        pagination: raw.pagination,
        counts: raw.counts,
        balances: raw.balances ?? [],
        rates: raw.rates ?? [],
        market: raw.market ?? [],
      };
      return { data, section, kind };
    },
    // Keep the shell on screen while a page, filter or cursor loads.
    placeholderData: (previous, last) =>
      last?.queryKey[1] === applicationId ? previous : undefined,
    refetchInterval: 30000,
  });

  const sameSection =
    query.data?.section === section && query.data?.kind === kind;

  return {
    data: query.data?.data,
    error: query.error,
    isPlaceholderData: query.isPlaceholderData && sameSection,
    sectionLoading: section !== null && !!query.data && !sameSection,
    refetch: async () => {
      await query.refetch();
    },
  };
}
