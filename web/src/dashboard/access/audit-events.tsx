import { useState } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { ErrorState } from "@/components/error-state";
import { LoadingRows } from "@/components/loading";
import { Modal } from "@/components/modal";
import { Table } from "@/components/table";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { date, t } from "@/i18n";
import { api } from "@/lib/api";
import type { AuditEvent, Pagination as PageMeta } from "@/lib/types";
import { Pagination } from "../pagination";

type AuditResponse = {
  events: AuditEvent[];
  pagination: PageMeta;
};

function summarizeDetail(detail: Record<string, unknown>): string {
  const parts: string[] = [];
  for (const key of ["user", "role", "display_name", "key_id", "name", "id"]) {
    const val = detail[key];
    if (typeof val === "string" && val.trim()) {
      parts.push(`${key}: ${val}`);
    }
  }
  return parts.join(", ");
}

export function AuditEvents() {
  const [page, setPage] = useState(1);
  const [actor, setActor] = useState("");
  const [action, setAction] = useState("");
  const [selected, setSelected] = useState<AuditEvent | null>(null);

  const query = useQuery({
    queryKey: ["access", "audit-events", page, actor.trim(), action.trim()],
    queryFn: () =>
      api<AuditResponse>("audit-events", {
        page,
        page_size: 25,
        actor: actor.trim(),
        action: action.trim(),
      }),
    placeholderData: keepPreviousData,
  });

  const events = query.data?.events ?? [];
  const pagination = query.data?.pagination;
  const hasFilter = !!(actor.trim() || action.trim());

  return (
    <>
      <div className="toolbar">
        <Input
          type="search"
          aria-label={t("Actor")}
          placeholder={t("Filter by Actor")}
          value={actor}
          onChange={(e) => {
            setActor(e.target.value);
            setPage(1);
          }}
        />
        <Input
          type="search"
          aria-label={t("Action")}
          placeholder={t("Filter by Action")}
          value={action}
          onChange={(e) => {
            setAction(e.target.value);
            setPage(1);
          }}
        />
        {hasFilter && (
          <Button
            variant="outline"
            onClick={() => {
              setActor("");
              setAction("");
              setPage(1);
            }}
          >
            {t("Clear")}
          </Button>
        )}
      </div>

      {query.isPending ? (
        <LoadingRows />
      ) : query.error ? (
        <ErrorState error={query.error} retry={() => void query.refetch()} />
      ) : (
        <>
          <Table
            label="Audit Events"
            headers={["Time", "Actor", "Action", "Summary", ""]}
            empty={events.length === 0}
            emptyText={hasFilter ? "No Matches" : "No audit events found."}
            stacked
          >
            {events.map((event) => {
              const summary = summarizeDetail(event.detail);
              return (
                <tr key={event.id}>
                  <td
                    data-label={t("Time")}
                    className="whitespace-nowrap tabular-nums"
                  >
                    {date(event.created)}
                  </td>
                  <td data-label={t("Actor")}>{event.actor}</td>
                  <td data-label={t("Action")}>
                    <code>{event.action}</code>
                  </td>
                  <td data-label={t("Summary")}>
                    <span className="text-sm text-muted-foreground">
                      {summary || "—"}
                    </span>
                  </td>
                  <td>
                    <div className="flex w-full justify-end">
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => setSelected(event)}
                      >
                        {t("Details")}
                      </Button>
                    </div>
                  </td>
                </tr>
              );
            })}
          </Table>
          <Pagination
            pagination={pagination}
            itemCount={events.length}
            busy={query.isPlaceholderData}
            onPage={setPage}
          />
        </>
      )}

      {selected && (
        <Modal title="Audit Event Details" wide close={() => setSelected(null)}>
          <div className="grid gap-3 text-sm">
            <div className="pair">
              <span className="text-muted-foreground">{t("Time")}</span>
              <span className="tabular-nums">{date(selected.created)}</span>
            </div>
            <div className="pair">
              <span className="text-muted-foreground">{t("Actor")}</span>
              <span>{selected.actor}</span>
            </div>
            <div className="pair">
              <span className="text-muted-foreground">{t("Action")}</span>
              <code>{selected.action}</code>
            </div>
            <pre className="audit-detail-json">
              {JSON.stringify(selected.detail, null, 2)}
            </pre>
          </div>
        </Modal>
      )}
    </>
  );
}
