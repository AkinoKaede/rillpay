import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CircleCheck, Copy } from "lucide-react";
import { QRCodeSVG } from "qrcode.react";
import { Address } from "@/components/address";
import { LoadingScreen } from "@/components/loading";
import { Button } from "@/components/ui/button";
import { msg, received, t } from "@/i18n";
import { api, retryPaymentRead, ServiceError } from "@/lib/api";
import { copy } from "@/lib/clipboard";
import { explain, report } from "@/lib/errors";
import { useTitle } from "@/lib/use-title";
import type {
  Asset,
  Checkout,
  PendingTransaction,
  Quote,
  Transaction,
} from "@/lib/types";
import { AddressMenu, TransferDetails, TransferNotice } from "./address-panel";
import { TransactionSubmission } from "./transaction-submission";
import { PendingRow, TransferRow, transferKey } from "./transfers";
import { AssetPicker } from "./asset-picker";
import { LoadingAddress } from "./layout";

type Deposit = Pick<Checkout, "slots" | "address_limit" | "next_address_at"> & {
  recent_transactions: Transaction[];
  assets: Pick<Asset, "id" | "chain" | "symbol" | "contract">[];
  currency: string;
  expires_at: string;
  pending_transactions: PendingTransaction[];
  quote: Pick<
    Quote,
    "address" | "asset" | "minimum" | "accumulated" | "remaining" | "rate"
  > | null;
};

export function DepositWidget() {
  useTitle([t("Deposit")], false);
  const [session, setSession] = useState(location.hash.slice(1));
  const [selected, select] = useState("");
  const [slot, switchTo] = useState(1);
  useEffect(() => {
    if (window.parent === window) return;
    function receive(event: MessageEvent<{ type?: string; session?: string }>) {
      if (
        event.source === window.parent &&
        event.data?.type === "rillpay.session" &&
        typeof event.data.session === "string"
      )
        setSession(event.data.session);
    }
    window.addEventListener("message", receive);
    window.parent.postMessage({ type: "rillpay.ready" }, "*");
    return () => {
      window.removeEventListener("message", receive);
    };
  }, []);
  if (window.parent === window) return null;
  if (!session) return <LoadingScreen />;
  return (
    <Session
      session={session}
      {...{ slot, switchTo }}
      selected={selected}
      select={select}
    />
  );
}

function Session({
  session,
  slot,
  switchTo,
  selected,
  select,
}: {
  session: string;
  slot: number;
  switchTo: (slot: number) => void;
  selected: string;
  select: (id: string) => void;
}) {
  const [expiredSession, expireSession] = useState<string | null>(null);
  const expired = expiredSession === session;
  const client = useQueryClient();
  const key = (target: number) => ["widget", session, selected, target];
  const load = (target: number) =>
    api<Deposit>("/api/widget/v1/deposit", {
      session,
      asset: selected || undefined,
      slot: target,
    });
  const change = useMutation({ mutationFn: load, onError: report });
  function chooseSlot(target: number) {
    const queryKey = key(target);
    change.mutate(target, {
      onSuccess: async (result) => {
        await client.cancelQueries({ queryKey, exact: true });
        client.setQueryData(queryKey, result);
        switchTo(target);
      },
    });
  }
  const { data, error, refetch, isPlaceholderData } = useQuery({
    queryKey: key(slot),
    queryFn: () => load(slot),
    placeholderData: (previous, query) =>
      previous &&
      (query?.queryKey[2] === selected
        ? previous
        : { ...previous, quote: null }),
    enabled: !expired,
    retry: retryPaymentRead,
    gcTime: 0,
    refetchInterval: (q) =>
      ["NOT_FOUND", "CLOSED"].includes(q.state.error?.message ?? "")
        ? false
        : q.state.data?.pending_transactions.length
          ? 2000
          : 10000,
  });
  const end = data?.expires_at;
  useEffect(() => {
    if (!end) return;
    const check = () => {
      if (Date.now() >= Date.parse(end)) expireSession(session);
    };
    const timer = setTimeout(check, Math.max(0, Date.parse(end) - Date.now()));
    document.addEventListener("visibilitychange", check);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", check);
    };
  }, [end, session]);
  if (expired || error?.message === "NOT_FOUND")
    return (
      <main className="deposit-widget">
        <p role="alert" className="outcome">
          {t("Session expired. Reopen the deposit widget.")}
        </p>
      </main>
    );
  if (error?.message === "CLOSED")
    return (
      <main className="deposit-widget">
        <p role="alert" className="outcome">
          {t(
            "This account no longer accepts deposits. Do not send funds to its addresses.",
          )}
        </p>
      </main>
    );
  if (error instanceof ServiceError)
    return (
      <main className="deposit-widget">
        <div className="outcome">
          <Button onClick={() => void refetch()}>{t("Try Again")}</Button>
          {selected && (
            <Button variant="outline" onClick={() => select("")}>
              {msg.paymentOptions}
            </Button>
          )}
        </div>
      </main>
    );
  if (error)
    return (
      <main className="deposit-widget">
        <div role="alert" className="outcome">
          {explain(error)}
          <Button onClick={() => (selected ? select("") : void refetch())}>
            {selected ? msg.paymentOptions : t("Try Again")}
          </Button>
        </div>
      </main>
    );
  if (!data) return <LoadingScreen />;
  return (
    <main className="deposit-widget">
      <DepositContent
        data={data}
        select={select}
        {...{ slot, session }}
        switching={isPlaceholderData && !!selected && !data.quote}
        changing={change.isPending || isPlaceholderData}
        switchTo={chooseSlot}
        refresh={() => void refetch()}
      />
    </main>
  );
}

export function DepositContent({
  data,
  select,
  slot,
  switchTo,
  refresh,
  switching,
  changing,
  session,
}: {
  slot: number;
  switchTo: (slot: number) => void;
  refresh: () => void;
  switching: boolean;
  changing: boolean;
  session: string;
  data: Deposit;
  select: (id: string) => void;
}) {
  const {
    assets,
    quote,
    currency,
    pending_transactions: pending,
    recent_transactions,
  } = data;
  const inline =
    new URLSearchParams(location.search).get("appearance") === "inline";
  const asset = assets.find((a) => a.id === quote?.asset);
  return (
    <section className="pay-card" data-inline={inline || undefined}>
      <div className="widget-options">
        {!inline && <h2>{t("Deposit")}</h2>}
        {assets.length ? (
          <div className="funding-options">
            <AssetPicker
              assets={assets}
              selected={asset}
              choose={select}
              disabled={changing}
            />
          </div>
        ) : (
          <p>{t("No Payment Options")}</p>
        )}
      </div>
      {quote && asset ? (
        <div className="details">
          <div className="qr">
            <QRCodeSVG
              value={quote.address}
              marginSize={4}
              level="Q"
              size={188}
              fgColor="#171717"
              title={quote.address}
            />
          </div>
          <AddressMenu
            slots={data.slots}
            {...{ data, slot, switchTo, refresh, changing }}
          />
          <div className="address">
            <Address full value={quote.address} copyable={false} />
          </div>
          <Button size="lg" onClick={() => void copy(quote.address)}>
            <Copy />
            {msg.copyAddress}
          </Button>
          <TransferNotice asset={asset} />
          <TransferDetails asset={asset} quote={quote} />
          <TransactionSubmission
            session={session}
            chain={asset.chain}
            refresh={refresh}
          />
        </div>
      ) : switching ? (
        <LoadingAddress compact />
      ) : (
        !!assets.length && (
          <p className="widget-choice">
            {t("Choose an asset and network to see the deposit address.")}
          </p>
        )
      )}
      <div className="pay-facts">
        {asset && asset.symbol !== currency && (
          <div className="widget-facts">
            <small>
              {t(
                "We convert each deposit to {currency} at the rate in effect when the network confirms it.",
                { currency },
              )}
            </small>
          </div>
        )}
      </div>
      <div className="history summary" aria-live="polite">
        <h3>{t("Recents")}</h3>
        {pending.length + recent_transactions.length === 0 ? (
          <p>{t("No Payments Yet")}</p>
        ) : (
          <ul className="payments">
            {pending.map((entry) => (
              <PendingRow
                slots={data.slots}
                key={transferKey(entry)}
                entry={entry}
              />
            ))}
            {recent_transactions.map((entry) => {
              const review = entry.status === "review";
              const state = review ? (
                <span className="review">{t("Review")}</span>
              ) : entry.credit_id ? (
                <span className="settled">
                  <CircleCheck size={14} aria-hidden="true" />
                  {t("Credited")}
                </span>
              ) : (
                <span className="pending-state">{t("Accumulating")}</span>
              );
              return (
                <TransferRow
                  slots={data.slots}
                  key={transferKey(entry)}
                  entry={entry}
                  state={state}
                  note={
                    entry.value && entry.token !== currency
                      ? received(entry.value, currency)
                      : undefined
                  }
                />
              );
            })}
          </ul>
        )}
      </div>
    </section>
  );
}
