import type { ReactNode } from "react";
import { t } from "@/i18n";
import { cn } from "@/lib/utils";

export function DetailList({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return <dl className={cn("grid gap-2 text-sm", className)}>{children}</dl>;
}

export function DetailRow({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
      <dt className="shrink-0 text-muted-foreground">{t(label)}</dt>
      <dd className="flex min-w-0 items-center gap-1 [overflow-wrap:anywhere]">
        {children}
      </dd>
    </div>
  );
}
