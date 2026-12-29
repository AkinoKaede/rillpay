import { useEffect, useState } from "react";
import { embeddedPayment } from "@/lib/embed";
import { CheckCircle2, CircleSlash, Clock, ClockAlert } from "lucide-react";
import { Copy } from "@/components/address";
import { Button } from "@/components/ui/button";
import { amount, locale, msg, outstanding, received, t } from "@/i18n";
import type { Checkout, User } from "@/lib/types";
import { useOrderExpiry } from "@/lib/use-order-expiry";
import { useTitle } from "@/lib/use-title";
import { AddressPanel } from "./address-panel";
import { AssetPicker } from "./asset-picker";
import { Countdown } from "./countdown";
import { Head, Layout, LoadingAddress } from "./layout";
import { TransactionSubmission } from "./transaction-submission";
import { PendingRow, transferKey, TransferRow } from "./transfers";
import type { CheckoutState } from "./use-checkout";

function ApplicationReturn({ url, name }: { url: string; name: string }) {
  const application = name.trim();
  const spaced =
    locale.startsWith("zh") &&
    /^[\p{Script=Latin}\p{Script=Cyrillic}0-9]/u.test(application);
  const label = spaced ? " " + application : application;
  const [seconds, setSeconds] = useState(3);
  useEffect(() => {
    if (seconds === 0) {
      window.location.replace(url);
      return;
    }
    const timer = window.setTimeout(() => setSeconds(seconds - 1), 1000);
    return () => window.clearTimeout(timer);
  }, [seconds, url]);

  return (
    <>
      <p>
        {t("Returning to {application} in {seconds}s", {
          application: label,
          seconds,
        })}
      </p>
      <Button size="lg" onClick={() => window.location.replace(url)}>
        {t("Return to {application}", { application: label })}
      </Button>
    </>
  );
}

function Outcome({ order }: { order: Checkout["order"] }) {
  const paid = order.status === "paid";
  return (
    <div className="outcome" data-status={order.status}>
      {paid ? <CheckCircle2 size={44} /> : <CircleSlash size={44} />}
      <h2>
        {paid
          ? msg.paymentReceived
          : t(order.status[0].toUpperCase() + order.status.slice(1))}
      </h2>
      {(paid || Number(order.paid) > 0) && (
        <b>
          {t("Received {amount}", { amount: received(order.paid, order.fiat) })}
        </b>
      )}
      {paid && order.redirect_url && !embeddedPayment ? (
        <ApplicationReturn url={order.redirect_url} name={order.name} />
      ) : (
        <p>
          {t(
            paid
              ? "You can close this page."
              : "Do not send funds to this order. Ask the seller for a new payment link, or contact them if you have already paid.",
          )}
        </p>
      )}
    </div>
  );
}

/** One fixed amount, paid once. */
export function PaymentPage({
  checkout,
  data,
  user,
  openDashboard,
}: {
  checkout: CheckoutState;
  data: Checkout;
  user?: User;
  openDashboard?: () => void;
}) {
  const { asset, switching, select, renew, changing, refresh } = checkout;
  const { order, quote, assets, slots } = data;
  const pending = data.pending_transactions;
  const settled = data.recent_transactions;
  const elapsed = useOrderExpiry(order);
  const expired = order.status === "open" && (elapsed || order.expired);
  const started = Number(order.paid) > 0;
  const inProgress =
    started ||
    pending.length > 0 ||
    settled.some((entry) => entry.accumulating);
  const open = order.status === "open" && (!expired || inProgress);
  const due = quote?.amount_to_send ?? "0";
  const covered = !!quote && pending.length > 0 && due === "0";
  const paying = open && !covered;
  const total = amount(order.amount, order.fiat);
  const headline =
    open && started ? outstanding(order.remaining, order.fiat) : total;
  const statusTitle =
    order.status === "paid"
      ? msg.paymentReceived
      : order.status !== "open"
        ? t(order.status[0].toUpperCase() + order.status.slice(1))
        : expired && !inProgress
          ? t("Order Expired")
          : covered
            ? t("Confirming Your Payment")
            : headline;
  useTitle([statusTitle, order.name], false);
  return (
    <Layout openDashboard={openDashboard}>
      <div className="pay-side">
        <Head title={order.name} testnet={!data.live}>
          <strong>
            {headline.slice(0, -order.fiat.length)}
            <span>{order.fiat}</span>
            {open && started && (
              <>
                {" "}
                <span className="order-total">/ {total}</span>
              </>
            )}
          </strong>
          <p>{order.id}</p>
          {paying && order.expires_at && !expired && (
            <div className="payment-deadline">
              <Clock size={15} aria-hidden="true" />
              {t("Time Left to Pay")}
              <Countdown until={order.expires_at} done={refresh} />
            </div>
          )}
          {expired && inProgress && (
            <div className="notice payment-expiry" role="status">
              <ClockAlert size={18} aria-hidden="true" />
              <div>
                <b>{t("Order Expired")}</b>
                <p>
                  {covered
                    ? t("Late payments may require merchant review.")
                    : t(
                        "You can still complete this payment. Late payments may require merchant review.",
                      )}
                </p>
              </div>
            </div>
          )}
        </Head>
        {open && !!assets.length && (
          <div className="funding-options">
            <AssetPicker
              assets={assets}
              selected={asset}
              choose={select}
              disabled={!paying || changing}
            />
          </div>
        )}
      </div>
      <div className="pay-main">
        {open && covered && (
          <div className="outcome" data-status="confirming">
            <Clock size={44} aria-hidden="true" />
            <h2 role="status">{t("Confirming Your Payment")}</h2>
            <p>
              {t(
                "You sent the full amount, so there is nothing more to pay. You can close this page.",
              )}
            </p>
          </div>
        )}
        {expired && !inProgress && (
          <div className="outcome" data-status="expired">
            <ClockAlert size={44} aria-hidden="true" />
            <h2 role="status">{t("Order Expired")}</h2>
            <p>
              {t(
                "Get a new payment link. If you already sent funds, wait for confirmation.",
              )}
            </p>
          </div>
        )}
        {order.status !== "open" && <Outcome order={order} />}
        {paying && !assets.length && <p>{t("No Payment Options")}</p>}
        {paying && !switching && !asset && !!assets.length && (
          <p className="choose">
            {t("Choose an asset and network to see the payment address.")}
          </p>
        )}
        {paying && switching && <LoadingAddress />}
        {paying && quote?.expired && asset && (
          <div className="details">
            <div className="notice" role="status">
              <Clock size={18} />
              <div>
                <b>{t("This Quote Has Expired")}</b>
                <p>
                  {t(
                    "Refresh the quote before paying. Your address stays the same.",
                  )}
                </p>
              </div>
            </div>
            <Button size="lg" onClick={renew} disabled={changing}>
              {t("Refresh Quote")}
            </Button>
            <TransactionSubmission
              token={checkout.token}
              chain={asset.chain}
              refresh={refresh}
            />
          </div>
        )}
        {paying && quote && !quote.expired && asset && (
          <AddressPanel
            {...{ checkout, quote, asset, user, data }}
            simulated={due}
            top={
              <div className="due">
                {Number(quote.excess) > 0 ? (
                  <span role="alert" className="text-warning">
                    {t("This address would overpay by {amount}.", {
                      amount: received(quote.excess, order.fiat),
                    })}
                  </span>
                ) : (
                  <span>
                    {started || due !== quote.due
                      ? t("Remaining to Pay")
                      : msg.amountDue}
                  </span>
                )}
                <b>
                  {due} {asset.symbol}
                  <Copy text={due} />
                </b>
              </div>
            }
          />
        )}
      </div>
      <div className="pay-facts">
        {paying && quote && asset && !quote.expired && (
          <div className="widget-facts">
            {/* Another asset is still confirming, and its value is not known yet. */}
            {quote.other_pending && (
              <p>
                {t(
                  "Another payment is still confirming and may lower this amount. Wait for it before you send more.",
                )}
              </p>
            )}
            {quote.locked_until && (
              <div className="pair">
                <span>{t("Rate Locked For")}</span>
                <b>
                  <Countdown until={quote.locked_until} done={refresh} />
                </b>
              </div>
            )}
          </div>
        )}
      </div>
      {pending.length + settled.length > 0 && (
        <div className="summary history">
          <h3>{t("Transactions")}</h3>
          <ul className="payments">
            {pending.map((entry) => (
              <PendingRow
                slots={slots}
                key={transferKey(entry)}
                entry={entry}
              />
            ))}
            {settled.map((entry) => (
              <TransferRow
                key={transferKey(entry)}
                entry={entry}
                slots={slots}
                state={
                  entry.accumulating ? (
                    <span className="pending-state">{t("Accumulating")}</span>
                  ) : (
                    <span className="settled">
                      <CheckCircle2 size={14} aria-hidden="true" />
                      {t("Confirmed")}
                    </span>
                  )
                }
              />
            ))}
          </ul>
        </div>
      )}
    </Layout>
  );
}
