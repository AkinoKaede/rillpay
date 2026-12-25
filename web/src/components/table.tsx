import type { ReactNode } from "react";
import { Inbox } from "lucide-react";
import { t } from "@/i18n";
import { ScrollArea } from "./scroll-area";

export function Table({
  label,
  headers,
  children,
  empty,
  emptyText,
  stacked,
}: {
  label: string;
  headers: string[];
  children: ReactNode;
  empty: boolean;
  emptyText: string;
  // On phones, show each row as labelled lines. Cells need data-label.
  stacked?: boolean;
}) {
  return (
    <ScrollArea
      label={t(label)}
      className={stacked ? "table-shell stacked" : "table-shell"}
    >
      <table>
        <thead>
          <tr>
            {headers.map((h) => (
              <th key={h}>{t(h)}</th>
            ))}
          </tr>
        </thead>
        <tbody>{children}</tbody>
      </table>
      {empty && (
        <div className="empty">
          <Inbox />
          {t(emptyText)}
        </div>
      )}
    </ScrollArea>
  );
}
export function Badge({ status }: { status: string }) {
  return (
    <span data-status={status} className="badge">
      {t(status[0].toUpperCase() + status.slice(1))}
    </span>
  );
}
