import { Button } from "@/components/ui/button";
import { t } from "@/i18n";

export function Pager({
  cursor,
  next,
  busy,
  paginate,
}: {
  cursor: string;
  next?: string | null;
  busy?: boolean;
  paginate: (cursor: string) => void;
}) {
  if (!cursor && !next) return null;
  return (
    <div className="actions">
      {cursor && (
        <Button variant="outline" onClick={() => paginate("")}>
          {t("Latest")}
        </Button>
      )}
      {next && (
        <Button
          variant="outline"
          disabled={busy}
          onClick={() => paginate(next)}
        >
          {t("Next")}
        </Button>
      )}
    </div>
  );
}
