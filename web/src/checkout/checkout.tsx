import { TriangleAlert } from "lucide-react";
import { LoadingScreen } from "@/components/loading";
import { Button } from "@/components/ui/button";
import { msg, t } from "@/i18n";
import { ServiceError } from "@/lib/api";
import { explain } from "@/lib/errors";
import type { User } from "@/lib/types";
import { Head, Layout } from "./layout";
import { PaymentPage } from "./payment-page";
import { useCheckout } from "./use-checkout";

export function Checkout({
  token,
  user,
  openDashboard,
}: {
  token: string;
  user?: User;
  openDashboard?: () => void;
}) {
  const checkout = useCheckout(token);
  const { data, loading, error, refresh, reset } = checkout;
  if (data && !error) {
    return (
      <PaymentPage
        checkout={checkout}
        data={data}
        user={user}
        openDashboard={openDashboard}
      />
    );
  }
  if (loading) return <LoadingScreen />;
  return (
    <Layout openDashboard={openDashboard}>
      <div className="pay-side">
        <Head />
      </div>
      <div className="pay-main">
        <div className="outcome">
          {!(error instanceof ServiceError) && (
            <>
              <TriangleAlert size={44} />
              <p role="alert">{explain(error)}</p>
            </>
          )}
          <div className="actions">
            <Button onClick={refresh}>{t("Try Again")}</Button>
            {reset && (
              <Button variant="outline" onClick={reset}>
                {msg.paymentOptions}
              </Button>
            )}
          </div>
        </div>
      </div>
    </Layout>
  );
}
