import { useCallback, useEffect, useState } from "react";

export type DetailFilter = {
  start?: string;
  end?: string;
  status?: string;
  id?: string;
};

const pages = [
  "Dashboard",
  "Orders",
  "Deposits",
  "Deposit Addresses",
  "Payments",
  "Webhook Deliveries",
  "Sweeps",
  "Assets",
  "Exchange Rates",
  "RPC",
  "Settings",
  "Security",
];
const slug = (page: string) => page.toLowerCase().replaceAll(" ", "-");

export type Route = {
  page: string;
  tab: string;
  filter: DetailFilter;
  search: string;
  cursor: string;
  /** The network open on the RPC page. */
  chain?: number;
};

function read(): Route {
  const query = new URLSearchParams(location.search);
  const filter: DetailFilter = {};
  const tab = query.get("tab");
  for (const key of ["id", "status", "start", "end"] as const) {
    const value = query.get(key);
    const dated = key === "start" || key === "end";
    if (value && !(dated && Number.isNaN(Date.parse(value))))
      filter[key] = value;
  }
  return {
    page: pages.find((page) => slug(page) === query.get("page")) ?? "Dashboard",
    tab: tab === "fees" || tab === "policy" ? tab : "pending",
    filter,
    search: query.get("search")?.trim() ?? "",
    cursor: query.get("cursor") ?? "",
    chain: Number(query.get("chain")) || undefined,
  };
}

// The server only serves the app at "/", so the view lives in the query string.
export function useRoute() {
  const [route, setRoute] = useState(read);
  useEffect(() => {
    const sync = () => setRoute(read());
    addEventListener("popstate", sync);
    return () => removeEventListener("popstate", sync);
  }, []);
  const navigate = useCallback(
    ({
      page,
      tab,
      filter,
      search,
      cursor,
      chain,
    }: Pick<Route, "page"> & Partial<Omit<Route, "page">>) => {
      const query = new URLSearchParams();
      if (page !== "Dashboard") query.set("page", slug(page));
      if (tab && tab !== "pending") query.set("tab", tab);
      for (const [key, value] of Object.entries(filter ?? {}))
        if (value) query.set(key, value);
      if (search) query.set("search", search);
      if (cursor) query.set("cursor", cursor);
      if (chain) query.set("chain", String(chain));
      history.pushState(null, "", query.size ? `/?${query.toString()}` : "/");
      setRoute(read());
      scrollTo(0, 0);
    },
    [],
  );
  return [route, navigate] as const;
}
