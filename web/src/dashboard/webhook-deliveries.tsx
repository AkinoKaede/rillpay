import { useState } from "react";
import {
  keepPreviousData,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { RotateCw } from "lucide-react";
import { toast } from "sonner";
import { Address, Copy } from "@/components/address";
import { LoadingRows } from "@/components/loading";
import { Modal } from "@/components/modal";
import { Button } from "@/components/ui/button";
import { date, labeled, t } from "@/i18n";
import { api } from "@/lib/api";
import { explain, report } from "@/lib/errors";
import type { Pagination as PageMeta } from "@/lib/types";
import { listStatus } from "./list-status";
import { OrderLink } from "./order-link";
import { Pagination } from "./pagination";
import { StatusFilter } from "./status-filter";

type Delivery = {
  id: string;
  kind: string;
  order: string | null;
  tx: string | null;
  amount: string | null;
  token: string | null;
  state: "pending" | "running" | "retry" | "succeeded" | "dead";
  due: string | null;
  history:
    | {
        lease_version: number;
        started_at: string;
        http_status: number | null;
        error: string | null;
      }[]
    | null;
};
/** `search` is the ID of an order or deposit account, or a transaction. */
export type Scope = { search?: string; status?: string };

const page = "Webhook Deliveries";
const badge = { succeeded: "paid", dead: "review" } as Record<string, string>;

/**
 * The webhooks of one order, deposit account or transaction, or of the whole application.
 * Every transfer sends its own, so a deposit account can have many.
 */
export function WebhookDeliveries({
  applicationId,
  canWrite,
  scope,
  openOrder,
  close,
}: {
  applicationId: string;
  canWrite: boolean;
  scope: Scope;
  openOrder: (id: string) => void;
  close: () => void;
}) {
  const { search = "" } = scope;
  const [status, setStatus] = useState(scope.status);
  const [pageNumber, setPageNumber] = useState(1);
  const client = useQueryClient();
  const query = useQuery({
    queryKey: ["webhooks", applicationId, search, status, pageNumber],
    queryFn: () =>
      api<{
        deliveries: Delivery[];
        next: string | null;
        pagination?: PageMeta;
      }>("webhooks", {
        application_id: applicationId,
        search,
        state: status,
        page: pageNumber,
      }),
    placeholderData: keepPreviousData,
    refetchInterval: (q) =>
      q.state.data?.deliveries.some(
        (item) => item.state === "pending" || item.state === "running",
      )
        ? 2000
        : 15000,
  });
  const resend = useMutation({
    mutationFn: (id: string) =>
      api("retry-webhook", { application_id: applicationId, id }),
    onSuccess: () => {
      toast.success(t("Queued"));
    },
    // The dashboard counts the undelivered ones.
    onSettled: () =>
      Promise.all([
        query.refetch(),
        client.invalidateQueries({ queryKey: ["overview", applicationId] }),
      ]),
    onError: report,
  });
  const rows = query.data?.deliveries ?? [];
  return (
    <Modal wide title={page} close={close}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        {search ? (
          <span className="flex min-w-0 items-center">
            <Address value={search} />
          </span>
        ) : (
          <small>{t("All Orders and Deposits")}</small>
        )}
        <StatusFilter
          page={page}
          status={status}
          onChange={(value) => {
            setStatus(value);
            setPageNumber(1);
          }}
        />
      </div>
      {query.error && (
        <div className="notice" role="alert">
          {explain(query.error)}
          <Button variant="outline" size="sm" onClick={() => query.refetch()}>
            {t("Retry")}
          </Button>
        </div>
      )}
      {query.isPending && <LoadingRows />}
      {query.data && !rows.length && (
        <p className="py-6 text-center">
          {t(
            pageNumber > 1
              ? "End of List"
              : status
                ? "No Matches"
                : "No Deliveries Yet",
          )}
        </p>
      )}
      {!!rows.length && (
        <ul className="deliveries" aria-label={t(page)}>
          {rows.map((item) => (
            <li key={item.id}>
              <div>
                <b>
                  {item.amount ? item.amount + " " + item.token : item.kind}
                </b>
                <span
                  className="badge"
                  data-status={badge[item.state] ?? "open"}
                >
                  {t(listStatus[page][item.state])}
                </span>
                {canWrite &&
                  ["retry", "dead", "succeeded"].includes(item.state) && (
                    <Button
                      variant="outline"
                      size="sm"
                      disabled={resend.isPending}
                      onClick={() => resend.mutate(item.id)}
                    >
                      <RotateCw />
                      {t("Resend")}
                    </Button>
                  )}
              </div>
              {item.amount && <small>{item.kind}</small>}
              {item.order && item.order !== search && (
                <OrderLink
                  id={item.order}
                  open={(id) => {
                    close();
                    openOrder(id);
                  }}
                />
              )}
              {item.tx && item.tx !== search && (
                <span>
                  <Address value={item.tx} />
                </span>
              )}
              <span>
                <code>{item.id}</code>
                <Copy text={item.id} />
              </span>
              {item.due && (
                <small>{labeled("Next Attempt", date(item.due))}</small>
              )}
              {!!item.history?.length && (
                <details>
                  <summary>
                    {t("Attempts")} ({item.history.length})
                  </summary>
                  {item.history.map((attempt) => (
                    <div className="pair" key={attempt.lease_version}>
                      <small>{date(attempt.started_at)}</small>
                      <code>
                        {attempt.http_status ?? attempt.error ?? t("Sending")}
                      </code>
                    </div>
                  ))}
                </details>
              )}
            </li>
          ))}
        </ul>
      )}
      <Pagination
        pagination={query.data?.pagination}
        itemCount={rows.length}
        busy={query.isPlaceholderData}
        onPage={setPageNumber}
      />
    </Modal>
  );
}
