import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, retryPaymentRead, ServiceError } from "@/lib/api";
import { embeddedPayment, notifyApplication } from "@/lib/embed";
import { report } from "@/lib/errors";
import type { Checkout } from "@/lib/types";
import { useLiveQuery } from "@/lib/use-live-query";

/** The order behind a payment link, with the asset and address slot in use. */
export function useCheckout(token: string) {
  useLiveQuery("checkout", token);
  const storageKey = "rillpay.checkout." + token;
  const [selected, select] = useState(() =>
    embeddedPayment ? "" : sessionStorage.getItem(storageKey + ".asset") || "",
  );
  const [slot, switchTo] = useState(() =>
    embeddedPayment
      ? 1
      : Number(sessionStorage.getItem(storageKey + ".slot")) || 1,
  );
  useEffect(() => {
    if (embeddedPayment) return;
    sessionStorage.setItem(storageKey + ".asset", selected);
    sessionStorage.setItem(storageKey + ".slot", String(slot));
  }, [storageKey, selected, slot]);
  const queries = useQueryClient();
  const key = (target: number) => ["checkout", token, selected, target];
  const load = (target: number, renew = false) =>
    api<Checkout>("/api/checkout/v1/" + token, {
      asset: selected || undefined,
      slot: target,
      auto_select: true,
      refresh_quote: renew,
    });
  const query = useQuery<Checkout>({
    queryKey: key(slot),
    queryFn: () => load(slot),
    placeholderData: (previous) =>
      previous && { ...previous, quote: undefined },
    refetchInterval: (q) => {
      if (q.state.data?.pending_transactions.length) return 2000;
      return q.state.data?.order.status === "open" || !q.state.data
        ? 15000
        : false;
    },
    gcTime: 0,
    retry: retryPaymentRead,
  });
  // Commit a new selection only after the gateway has returned its address.
  const change = useMutation({
    mutationFn: ({ target, renew }: { target: number; renew: boolean }) =>
      load(target, renew),
    onError: report,
  });
  function request(target: number, renew = false) {
    const queryKey = key(target);
    change.mutate(
      { target, renew },
      {
        onSuccess: async (result) => {
          await queries.cancelQueries({ queryKey, exact: true });
          queries.setQueryData(queryKey, result);
          switchTo(target);
        },
      },
    );
  }
  const { data } = query;
  const { id, status, paid, amount, fiat } = data?.order ?? {};
  const confirming = !!data?.pending_transactions.length;
  useEffect(() => {
    if (id)
      notifyApplication({
        type: "rillpay.payment",
        payment: { id, status, paid, amount, currency: fiat, confirming },
      });
  }, [id, status, paid, amount, fiat, confirming]);
  const error =
    query.error instanceof ServiceError ? undefined : query.error?.message;
  useEffect(() => {
    if (error) notifyApplication({ type: "rillpay.error", code: error });
  }, [error]);
  return {
    token,
    data,
    loading: query.isPending,
    /** An asset was picked and its address is still on the way. */
    switching: query.isPlaceholderData && !!selected,
    error: query.error,
    refresh: () => void query.refetch(),
    asset: data?.assets.find((a) => a.id === (data.quote?.asset || selected)),
    select,
    slot,
    changing: change.isPending,
    switchTo: (target: number) => request(target),
    renew: () => request(slot, true),
    /** Back to the first choice, or null when nothing was chosen. */
    reset:
      selected || slot !== 1
        ? () => {
            select("");
            switchTo(1);
          }
        : null,
  };
}
export type CheckoutState = ReturnType<typeof useCheckout>;
