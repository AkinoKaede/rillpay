import { ChevronLeft, ChevronRight } from "lucide-react";
import { locale, t } from "@/i18n";
import type { Pagination as PageMeta } from "@/lib/types";

export function pageWindow(current: number, total: number): (number | "…")[] {
  if (total <= 7) {
    return Array.from({ length: total }, (_, i) => i + 1);
  }
  const items: (number | "…")[] = [1];
  const start = Math.max(2, current - 1);
  const end = Math.min(total - 1, current + 1);
  if (start > 2) items.push("…");
  for (let p = start; p <= end; p++) items.push(p);
  if (end < total - 1) items.push("…");
  items.push(total);
  return items;
}

export function Pagination({
  pagination,
  itemCount,
  cursor,
  next,
  busy,
  onPage,
  onCursor,
}: {
  pagination?: PageMeta;
  itemCount: number;
  cursor?: string;
  next?: string | null;
  busy?: boolean;
  onPage: (page: number) => void;
  onCursor?: (cursor: string) => void;
}) {
  // Legacy cursor URL bookmark fallback
  if (cursor && onCursor) {
    return (
      <nav className="pagination-bar" aria-label={t("Pagination")}>
        <div className="pagination-nav ml-auto">
          <button type="button" onClick={() => onCursor("")}>
            {t("Latest")}
          </button>
          {next && (
            <button
              type="button"
              disabled={busy}
              onClick={() => onCursor(next)}
            >
              {t("Next")}
            </button>
          )}
        </div>
      </nav>
    );
  }

  if (!pagination || pagination.total === 0) return null;

  const { page, page_size, total, pages } = pagination;
  const from = itemCount > 0 ? (page - 1) * page_size + 1 : 0;
  const to = itemCount > 0 ? Math.min(total, from + itemCount - 1) : 0;
  const fmt = (n: number) => n.toLocaleString(locale);
  const items = pageWindow(page, pages);

  return (
    <nav className="pagination-bar" aria-label={t("Pagination")}>
      <p className="pagination-summary">
        {t("Showing {from}–{to} of {total}", {
          from: fmt(from),
          to: fmt(to),
          total: fmt(total),
        })}
      </p>
      {pages > 1 && (
        <div className="pagination-nav">
          <button
            type="button"
            disabled={busy || page <= 1}
            onClick={() => onPage(page - 1)}
            aria-label={t("Previous")}
          >
            <ChevronLeft size={14} aria-hidden="true" />
            <span className="hidden sm:inline">{t("Previous")}</span>
          </button>
          {items.map((item, idx) =>
            item === "…" ? (
              <span
                key={`ellipsis-${idx}`}
                className="page-gap"
                aria-hidden="true"
              >
                …
              </span>
            ) : (
              <button
                key={item}
                type="button"
                disabled={busy}
                aria-current={item === page ? "page" : undefined}
                onClick={() => {
                  if (item !== page) onPage(item);
                }}
              >
                {fmt(item)}
              </button>
            ),
          )}
          <button
            type="button"
            disabled={busy || page >= pages}
            onClick={() => onPage(page + 1)}
            aria-label={t("Next")}
          >
            <span className="hidden sm:inline">{t("Next")}</span>
            <ChevronRight size={14} aria-hidden="true" />
          </button>
        </div>
      )}
    </nav>
  );
}
