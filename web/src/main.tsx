import { createRoot } from "react-dom/client";
import {
  QueryClient,
  QueryClientProvider,
  useQuery,
} from "@tanstack/react-query";
import { Toaster } from "sonner";
import { Login } from "./auth/login";
import { lazy, Suspense, useCallback, useEffect, useState } from "react";
const loadDashboard = () => import("./dashboard/dashboard");
const loadCheckout = () => import("./checkout/checkout");
const Dashboard = lazy(() =>
  loadDashboard().then((m) => ({ default: m.Dashboard })),
);
const Checkout = lazy(() =>
  loadCheckout().then((m) => ({ default: m.Checkout })),
);
const Widget = lazy(() =>
  import("./checkout/deposit-widget").then((m) => ({
    default: m.DepositWidget,
  })),
);
import { embeddedPayment, observeFrame } from "@/lib/embed";
import { LoadingScreen } from "@/components/loading";
import { NotFound } from "@/components/not-found";
import { api } from "@/lib/api";
import { explain } from "@/lib/errors";
import { useTheme } from "@/lib/theme";
import { transitionView } from "@/lib/view-transition";
import type { User } from "@/lib/types";
import "./styles/tailwind.css";
import "./styles/app.scss";

type Session = {
  user?: User;
  initial: boolean;
  live: boolean;
  captcha?: string;
};

const client = new QueryClient({
  defaultOptions: { queries: { retry: 1, refetchOnWindowFocus: true } },
});
function App() {
  const [pathname, setPathname] = useState(() => location.pathname);
  const token = pathname.match(/^\/pay\/([\w-]+)$/)?.[1];
  const homeRoute = pathname === "/" || pathname === "/index.html";
  const knownRoute = homeRoute || Boolean(token);
  const status = useQuery({
    queryKey: ["session"],
    enabled: !embeddedPayment && knownRoute,
    queryFn: () => api<Session>("auth-status"),
    refetchInterval: 300_000,
  });
  useEffect(() => {
    const sync = () => {
      const next = location.pathname;
      if (next === pathname) return;
      transitionView(() => setPathname(next), "surface");
    };
    addEventListener("popstate", sync);
    return () => removeEventListener("popstate", sync);
  }, [pathname]);
  const openCheckout = useCallback(async (token: string) => {
    const fromDashboard = location.pathname + location.search;
    await loadCheckout();
    const target = "/pay/" + token;
    history.pushState({ fromDashboard }, "", target);
    transitionView(() => setPathname(target), "surface");
    scrollTo(0, 0);
  }, []);
  const openDashboard = useCallback(async () => {
    await loadDashboard();
    const saved = (history.state as { fromDashboard?: string } | null)
      ?.fromDashboard;
    const target =
      saved && saved.startsWith("/") && !saved.startsWith("/pay/")
        ? saved
        : "/";
    history.pushState(null, "", target);
    transitionView(() => setPathname("/"), "surface");
    scrollTo(0, 0);
  }, []);
  const goHome = useCallback(() => {
    history.pushState(null, "", "/");
    transitionView(() => setPathname("/"), "surface");
    scrollTo(0, 0);
  }, []);
  const onAuthenticated = useCallback(async () => {
    const [next] = await Promise.all([
      api<Session>("auth-status"),
      loadDashboard(),
    ]);
    transitionView(() => {
      client.setQueryData(["session"], next);
    }, "surface");
    scrollTo(0, 0);
  }, []);
  const onSignOut = useCallback(async () => {
    await api("auth-logout");
    const next = await api<Session>("auth-status").catch(() => ({
      initial: false,
      live: status.data?.live ?? true,
      captcha: status.data?.captcha,
    }));
    transitionView(() => {
      client.removeQueries({ predicate: (q) => q.queryKey[0] !== "session" });
      client.setQueryData(["session"], next);
    }, "surface");
    scrollTo(0, 0);
  }, [status.data?.captcha, status.data?.live]);

  if (!knownRoute) return <NotFound onHome={goHome} />;
  if (token)
    return (
      <Checkout
        token={token}
        user={status.data?.user}
        openDashboard={
          status.data?.user && !embeddedPayment ? openDashboard : undefined
        }
      />
    );
  if (!status.data)
    return status.error ? (
      <main className="empty">{explain(status.error)}</main>
    ) : (
      <LoadingScreen />
    );
  return status.data.user ? (
    <Dashboard
      user={status.data.user}
      live={status.data.live}
      onSignOut={onSignOut}
      openCheckout={openCheckout}
    />
  ) : (
    <Login
      initial={status.data.initial}
      live={status.data.live}
      siteKey={status.data.captcha}
      onAuthenticated={onAuthenticated}
    />
  );
}
function ThemedToaster() {
  const { resolved } = useTheme();
  return <Toaster richColors theme={resolved} position="bottom-center" />;
}
const root = document.getElementById("root")!;
observeFrame(root);
createRoot(root).render(
  <QueryClientProvider client={client}>
    <Suspense fallback={<LoadingScreen />}>
      {location.pathname === "/widget/deposit" ? <Widget /> : <App />}
    </Suspense>
    <ThemedToaster />
  </QueryClientProvider>,
);
