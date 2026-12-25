import { useState, type ReactNode } from "react";
import { LoaderCircle } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
} from "@/components/ui/dialog";
import { t } from "@/i18n";
import { cn } from "@/lib/utils";

export function Modal({
  title,
  children,
  close,
  wide = false,
}: {
  title: string;
  children: ReactNode;
  close: () => void;
  wide?: boolean;
}) {
  return (
    <Dialog open onOpenChange={(v) => !v && close()}>
      <DialogContent
        className={cn(
          "max-h-[92dvh] overflow-y-auto",
          wide ? "sm:max-w-[620px]" : "sm:max-w-[440px]",
        )}
      >
        <DialogHeader>
          <DialogTitle>{t(title)}</DialogTitle>
          <DialogDescription className="sr-only">RillPay</DialogDescription>
        </DialogHeader>
        {children}
      </DialogContent>
    </Dialog>
  );
}
// Explains the consequence and offers a way out before an action that is hard to undo.
export function Confirm({
  children,
  label,
  destructive = false,
  action,
  close,
}: {
  children: ReactNode;
  label: string;
  destructive?: boolean;
  action: () => Promise<unknown>;
  close: () => void;
}) {
  const [pending, setPending] = useState(false);
  return (
    <>
      <div className="grid gap-2 text-sm">{children}</div>
      <div className="flex flex-wrap justify-end gap-2">
        <Button type="button" variant="outline" onClick={close}>
          {t("Cancel")}
        </Button>
        <Button
          type="button"
          variant={destructive ? "destructive" : "default"}
          disabled={pending}
          onClick={async () => {
            setPending(true);
            try {
              await action();
            } finally {
              setPending(false);
            }
          }}
        >
          {pending && <LoaderCircle className="animate-spin" />}
          {t(label)}
        </Button>
      </div>
    </>
  );
}
