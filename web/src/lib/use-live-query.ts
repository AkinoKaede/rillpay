import { useEffect } from "react";
import { useQueryClient } from "@tanstack/react-query";

export function useLiveQuery(scope: "checkout" | "overview", id: string) {
  const queries = useQueryClient();
  useEffect(() => {
    const key = encodeURIComponent(id);
    const source = new EventSource(
      scope === "checkout"
        ? `/api/checkout/v1/${key}/events`
        : `/api/admin/v1/events/${key}`,
    );
    let timer: ReturnType<typeof setTimeout> | undefined;
    function refresh() {
      if (timer !== undefined) return;
      timer = setTimeout(() => {
        timer = undefined;
        void queries.invalidateQueries({ queryKey: [scope, id] });
        if (scope === "overview") {
          void queries.invalidateQueries({ queryKey: ["gas"] });
        }
      }, 120);
    }
    // Re-read the snapshot after every reconnect, including the initial handshake.
    source.onopen = () => {
      if (scope === "overview")
        void queries.invalidateQueries({ queryKey: ["rpc"] });
      refresh();
    };
    source.onmessage = (event) => {
      if (event.data === "rpc") {
        void queries.invalidateQueries({ queryKey: ["rpc"] });
      } else refresh();
    };
    return () => {
      clearTimeout(timer);
      source.close();
    };
  }, [queries, scope, id]);
}
