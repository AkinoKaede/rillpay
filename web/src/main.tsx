import { createRoot } from "react-dom/client";
import {
  QueryClient,
  QueryClientProvider,
  useQuery,
} from "@tanstack/react-query";
import { Toaster } from "sonner";
import { Login } from "./auth/login";
import { lazy, Suspense } from "react";
const Dashboard = lazy(() =>
  import("./dashboard/dashboard").then((m) => ({ default: m.Dashboard })),
);
const Checkout = lazy(() =>
  import("./checkout/checkout").then((m) => ({ default: m.Checkout })),
);
const Widget = lazy(() =>
  import("./checkout/deposit-widget").then((m) => ({
    default: m.DepositWidget,
  })),
);
import { embeddedPayment, observeFrame } from "@/lib/embed";
import { LoadingScreen } from "@/components/loading";
import { api } from "@/lib/api";
import { explain } from "@/lib/errors";
import type { User } from "@/lib/types";
import "./styles/tailwind.css";
import "./styles/app.scss";

const client = new QueryClient({
  defaultOptions: { queries: { retry: 1, refetchOnWindowFocus: true } },
});
function App() {
  const status = useQuery({
    queryKey: ["session"],
    enabled: !embeddedPayment,
    queryFn: () =>
      api<{
        user?: User;
        initial: boolean;
        live: boolean;
        captcha?: string;
      }>("auth-status"),
  });
  const token = location.pathname.match(/^\/pay\/([\w-]+)$/)?.[1];
  if (token) return <Checkout token={token} user={status.data?.user} />;
  if (!status.data)
    return status.error ? (
      <main className="empty">{explain(status.error)}</main>
    ) : (
      <LoadingScreen />
    );
  return status.data.user ? (
    <Dashboard user={status.data.user} live={status.data.live} />
  ) : (
    <Login
      initial={status.data.initial}
      live={status.data.live}
      siteKey={status.data.captcha}
    />
  );
}
const root = document.getElementById("root")!;
observeFrame(root);
createRoot(root).render(
  <QueryClientProvider client={client}>
    <Suspense fallback={<LoadingScreen />}>
      {location.pathname === "/widget/deposit" ? <Widget /> : <App />}
    </Suspense>
    <Toaster richColors position="bottom-center" />
  </QueryClientProvider>,
);
