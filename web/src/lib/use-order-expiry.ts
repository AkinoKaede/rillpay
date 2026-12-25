import { useCallback, useSyncExternalStore } from "react";
import type { Order } from "./types";

export function useOrderExpiry(order: Pick<Order, "status" | "expires_at">) {
  const end =
    order.status === "open" && order.expires_at
      ? Date.parse(order.expires_at)
      : Infinity;
  const subscribe = useCallback(
    (notify: () => void) => {
      let timer: number;
      function schedule() {
        const delay = end - Date.now();
        if (delay <= 0) notify();
        else
          timer = window.setTimeout(schedule, Math.min(delay, 2_147_483_647));
      }
      if (Number.isFinite(end)) schedule();
      return () => clearTimeout(timer);
    },
    [end],
  );
  return useSyncExternalStore(subscribe, () => Date.now() >= end);
}
