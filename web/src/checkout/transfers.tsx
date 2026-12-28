import type { ReactNode } from "react";
import { Address } from "@/components/address";
import { chainName, Icon } from "@/components/asset-icon";
import { date, t } from "@/i18n";
import type { Checkout, PendingTransaction, Transaction } from "@/lib/types";

type Transfer = PendingTransaction | Transaction;
export const transferKey = (entry: Transfer) =>
  [entry.chain_id, entry.tx, entry.log_index].join(":");

export function TransferRow({
  entry,
  slots,
  state,
  note,
  children,
}: {
  entry: Transfer;
  slots: Checkout["slots"];
  state: ReactNode;
  /** Shown after the amount: its value in the order's currency, or a reason. */
  note?: string;
  children?: ReactNode;
}) {
  const receiver =
    slots.length > 1 && slots.find((s) => s.address === entry.address);
  const token = entry.token && entry.token !== "UNKNOWN" ? entry.token : null;
  return (
    <li>
      <Icon asset={{ symbol: token ?? "?", chain: entry.chain_id }} />
      <b>
        {token
          ? [entry.amount, token].filter(Boolean).join(" ")
          : t("Unknown Token")}
        {note && <span>{note}</span>}
      </b>
      <span className="state">{state}</span>
      <small>
        {chainName(entry.chain_id)}
        {receiver && (
          <span>{t("Address {slot}", { slot: receiver.slot })}</span>
        )}
        {"confirmed_at" in entry && (
          <time dateTime={entry.confirmed_at}>{date(entry.confirmed_at)}</time>
        )}
      </small>
      <span className="tx">
        <Address value={entry.tx} />
      </span>
      {children}
    </li>
  );
}

/** A transfer on its way, with its confirmations. */
export function PendingRow({
  entry,
  slots,
}: {
  entry: PendingTransaction;
  slots: Checkout["slots"];
}) {
  const required = entry.required_confirmations;
  if (required == null)
    return (
      <TransferRow
        slots={slots}
        entry={entry}
        state={
          <span className="pending-state">
            {t(
              entry.confirmation_mode === "safe"
                ? "Safe Block"
                : "Waiting for Final Confirmation",
            )}
          </span>
        }
      />
    );
  return (
    <TransferRow
      slots={slots}
      entry={entry}
      state={
        <span className="pending-state">
          {Math.min(entry.confirmations, required)} / {required}
        </span>
      }
    >
      <progress
        aria-label={t("Confirmations")}
        value={entry.confirmations}
        max={required}
      />
    </TransferRow>
  );
}
