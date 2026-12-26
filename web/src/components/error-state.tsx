import type { ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { t } from "@/i18n";
import { explain } from "@/lib/errors";

export function ErrorState({
  error,
  retry,
  as: Tag = "div",
  children,
}: {
  error: unknown;
  retry: () => void;
  as?: "div" | "main";
  children?: ReactNode;
}) {
  return (
    <Tag className="empty">
      <span role="alert">{explain(error)}</span>
      <Button onClick={retry}>{t("Retry")}</Button>
      {children}
    </Tag>
  );
}
