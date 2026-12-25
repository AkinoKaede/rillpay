import { useState, type CSSProperties } from "react";
import { Logo } from "@/components/logo";
import { Skeleton } from "@/components/ui/skeleton";
import { t } from "@/i18n";

/** Continues the splash in index.html, which also holds its styles. */
export function LoadingScreen() {
  // Starts the animation where the splash left off instead of fading in again.
  const [style] = useState(
    () => ({ "--elapsed": `${-performance.now()}ms` }) as CSSProperties,
  );
  return (
    <main className="splash" style={style} role="status">
      <span className="sr-only">{t("Loading")}</span>
      <Logo />
      <div className="splash-track">
        <span />
      </div>
    </main>
  );
}

export function LoadingRows({ rows = 4 }: { rows?: number }) {
  return (
    <div className="grid w-full gap-3 py-2" role="status">
      <span className="sr-only">{t("Loading")}</span>
      {Array.from({ length: rows }, (_, row) => (
        <Skeleton key={row} className="h-10 w-full" />
      ))}
    </div>
  );
}

export function LoadingOverview() {
  return (
    <div className="grid gap-4" role="status">
      <span className="sr-only">{t("Loading")}</span>
      <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
        {Array.from({ length: 4 }, (_, card) => (
          <Skeleton key={card} className="h-28 rounded-xl" />
        ))}
      </div>
      <Skeleton className="h-72 rounded-xl" />
    </div>
  );
}
