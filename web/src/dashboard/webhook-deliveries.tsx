import { ListSearch } from "./list-search";
import { keepPreviousData, useMutation, useQuery } from "@tanstack/react-query";
import { RotateCw } from "lucide-react";
import { toast } from "sonner";
import { Table } from "@/components/table";
import { Button } from "@/components/ui/button";
import { Address, Copy } from "@/components/address";
import { LoadingRows } from "@/components/loading";
import { date, t } from "@/i18n";
import { api } from "@/lib/api";
import { explain, report } from "@/lib/errors";
import { listStatus } from "./list-status";
import { OrderLink } from "./order-link";
import { Pager } from "./pager";
import { StatusFilter } from "./status-filter";

type Delivery = {
  id: string;
  kind: string;
  order: string | null;
  reference: string | null;
  tx: string | null;
  credit_id: string | null;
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

const page = "Webhook Deliveries";
export function WebhookDeliveries({
  applicationId,
  canWrite,
  search,
  status,
  cursor,
  navigate,
  openOrder,
}: {
  applicationId: string;
  canWrite: boolean;
  search: string;
  status?: string;
  cursor: string;
  navigate: (filter: { id?: string; status?: string }, cursor?: string) => void;
  openOrder: (id: string) => void;
}) {
  const query = useQuery({
    queryKey: ["webhooks", applicationId, search, status, cursor],
    queryFn: () =>
      api<{ deliveries: Delivery[]; next: string | null }>("webhooks", {
        application_id: applicationId,
        search,
        state: status,
        cursor,
      }),
    placeholderData: keepPreviousData,
    refetchInterval: (q) =>
      q.state.data?.deliveries.some(
        (item) => item.state === "pending" || item.state === "running",
      )
        ? 2000
        : 15000,
  });
  const retry = useMutation({
    mutationFn: (id: string) =>
      api("retry-webhook", { application_id: applicationId, id }),
    onSuccess: () => {
      toast.success(t("Queued"));
    },
    onSettled: () => query.refetch(),
    onError: report,
  });
  const rows = query.data?.deliveries ?? [];
  return (
    <>
      <ListSearch
        search={search}
        hint="Order, Account, Transaction or Event ID"
        navigate={(id) => navigate({ id, status })}
      >
        <StatusFilter
          page={page}
          status={status}
          onChange={(value) => navigate({ id: search, status: value })}
        />
      </ListSearch>
      {query.error && (
        <div className="notice mb-4" role="alert">
          {explain(query.error)}
          <Button variant="outline" size="sm" onClick={() => query.refetch()}>
            {t("Retry")}
          </Button>
        </div>
      )}
      {query.isPending && <LoadingRows />}
      {query.data && (
        <Table
          label="Webhook Deliveries"
          headers={["Order", "Event", "Status", ""]}
          stacked
          empty={!rows.length}
          emptyText={
            cursor
              ? "End of List"
              : search || status
                ? "No Matches"
                : "No Deliveries Yet"
          }
        >
          {rows.map((item) => (
            <tr key={item.id}>
              <td>
                {item.order ? (
                  <OrderLink id={item.order} open={openOrder} />
                ) : (
                  <code>{item.id}</code>
                )}
                {item.reference !== item.order && (
                  <small>{item.reference}</small>
                )}
                {item.amount && (
                  <small>
                    {item.amount} {item.token}
                  </small>
                )}
              </td>
              <td data-label={t("Event")}>
                <div>
                  <b>{item.kind}</b>
                  <div className="flex items-center">
                    <code>{item.id}</code>
                    <Copy text={item.id} />
                  </div>
                  {item.credit_id && <small>{item.credit_id}</small>}
                  {item.tx && (
                    <div className="flex items-center">
                      <Address value={item.tx} />
                    </div>
                  )}
                </div>
              </td>
              <td data-label={t("Status")}>
                <div>
                  <span
                    className="badge"
                    data-status={
                      item.state === "succeeded"
                        ? "paid"
                        : item.state === "dead"
                          ? "review"
                          : "open"
                    }
                  >
                    {t(listStatus[page][item.state])}
                  </span>
                  {item.due && (
                    <small>
                      {t("Next Attempt")} · {date(item.due)}
                    </small>
                  )}
                  {!!item.history?.length && (
                    <details className="mt-2">
                      <summary>
                        {t("Details")} ({item.history.length})
                      </summary>
                      {item.history.map((attempt) => (
                        <div className="pair" key={attempt.lease_version}>
                          <small>{date(attempt.started_at)}</small>
                          <code>
                            {attempt.http_status ??
                              attempt.error ??
                              t("Sending")}
                          </code>
                        </div>
                      ))}
                    </details>
                  )}
                </div>
              </td>
              <td>
                {canWrite &&
                  ["retry", "dead", "succeeded"].includes(item.state) && (
                    <Button
                      variant="outline"
                      size="sm"
                      disabled={retry.isPending}
                      onClick={() => retry.mutate(item.id)}
                    >
                      <RotateCw />
                      {t("Redeliver")}
                    </Button>
                  )}
              </td>
            </tr>
          ))}
        </Table>
      )}
      <Pager
        cursor={cursor}
        next={query.data?.next}
        busy={query.isPlaceholderData}
        paginate={(next) => navigate({ id: search, status }, next)}
      />
    </>
  );
}
