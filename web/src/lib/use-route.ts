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
  "Sweeps",
  "Exchange Rates",
  "Networks",
  "Users",
  "Roles",
  "Audit Events",
  "Settings",
  "Security",
];
// The first tab of a page is not listed, and reads as "pending".
const tabs: Record<string, string[]> = {
  Sweeps: ["fees", "policy"],
  Networks: ["assets", "settings"],
};
const slug = (page: string) => page.toLowerCase().replaceAll(" ", "-");

export type Route = {
  page: string;
  tab: string;
  filter: DetailFilter;
  search: string;
  cursor: string;
  pageNumber: number;
  /** The network open on the Networks page. */
  chain?: number;
};

function read(): Route {
  const query = new URLSearchParams(location.search);
  const filter: DetailFilter = {};
  // Older links open pages that are now part of Networks.
  const moved = ["rpc", "assets"].includes(query.get("page") ?? "");
  const name = moved ? "networks" : query.get("page");
  const tab =
    query.get("page") === "assets" ? "assets" : (query.get("tab") ?? "");
  const page = pages.find((page) => slug(page) === name) ?? "Dashboard";
  for (const key of ["id", "status", "start", "end"] as const) {
    const value = query.get(key);
    const dated = key === "start" || key === "end";
    if (value && !(dated && Number.isNaN(Date.parse(value))))
      filter[key] = value;
  }
  const rawPage = Number(query.get("p"));
  const pageNumber = Number.isInteger(rawPage) && rawPage > 1 ? rawPage : 1;
  return {
    page,
    tab: tabs[page]?.includes(tab) ? tab : "pending",
    filter,
    search: query.get("search")?.trim() ?? "",
    cursor: query.get("cursor") ?? "",
    pageNumber,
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
      pageNumber,
      chain,
    }: Pick<Route, "page"> & Partial<Omit<Route, "page">>) => {
      const query = new URLSearchParams();
      if (page !== "Dashboard") query.set("page", slug(page));
      if (tab && tab !== "pending") query.set("tab", tab);
      for (const [key, value] of Object.entries(filter ?? {}))
        if (value) query.set(key, value);
      if (search) query.set("search", search);
      if (cursor) query.set("cursor", cursor);
      else if (pageNumber && pageNumber > 1) query.set("p", String(pageNumber));
      if (chain) query.set("chain", String(chain));
      history.pushState(null, "", query.size ? `/?${query.toString()}` : "/");
      setRoute(read());
      scrollTo(0, 0);
    },
    [],
  );
  return [route, navigate] as const;
}
