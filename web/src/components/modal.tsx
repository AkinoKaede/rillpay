import {
  createContext,
  useContext,
  useEffect,
  useState,
  type ReactNode,
} from "react";
import { LoaderCircle } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
  DrawerContent,
} from "@/components/ui/dialog";
import { t } from "@/i18n";
import { cn } from "@/lib/utils";

const ModalLock = createContext<(locked: boolean) => void>(() => {});

/** Prevents an enclosing Modal from closing while a request is in flight. */
export function useModalLock(locked: boolean) {
  const setLocked = useContext(ModalLock);
  useEffect(() => {
    if (!locked) return;
    setLocked(true);
    return () => setLocked(false);
  }, [locked, setLocked]);
}

export function Modal({
  title,
  children,
  close,
  wide = false,
  busy = false,
}: {
  title: string;
  children: ReactNode;
  close: () => void;
  wide?: boolean;
  busy?: boolean;
}) {
  const [childLocked, setChildLocked] = useState(false);
  const locked = busy || childLocked;
  return (
    <Dialog open onOpenChange={(v) => !v && !locked && close()}>
      <DialogContent
        closeDisabled={locked}
        onEscapeKeyDown={(event) => locked && event.preventDefault()}
        onPointerDownOutside={(event) => locked && event.preventDefault()}
        className={cn(
          "max-h-[92dvh] overflow-y-auto",
          wide ? "sm:max-w-[620px]" : "sm:max-w-[440px]",
        )}
      >
        <DialogHeader>
          <DialogTitle>{t(title)}</DialogTitle>
          <DialogDescription className="sr-only">RillPay</DialogDescription>
        </DialogHeader>
        <ModalLock.Provider value={setChildLocked}>
          {children}
        </ModalLock.Provider>
      </DialogContent>
    </Dialog>
  );
}

export function Drawer({
  title,
  subtitle,
  badge,
  footer,
  children,
  close,
  busy = false,
}: {
  title: ReactNode;
  subtitle?: ReactNode;
  badge?: ReactNode;
  footer?: ReactNode;
  children: ReactNode;
  close: () => void;
  busy?: boolean;
}) {
  const [childLocked, setChildLocked] = useState(false);
  const locked = busy || childLocked;
  return (
    <Dialog open onOpenChange={(v) => !v && !locked && close()}>
      <DrawerContent
        closeDisabled={locked}
        onEscapeKeyDown={(event) => locked && event.preventDefault()}
        onPointerDownOutside={(event) => locked && event.preventDefault()}
      >
        <div className="drawer-header">
          <div className="flex flex-wrap items-center gap-2">
            <DialogTitle className="text-base font-semibold">
              {typeof title === "string" ? t(title) : title}
            </DialogTitle>
            {badge}
          </div>
          {subtitle && (
            <small className="block [overflow-wrap:anywhere]">{subtitle}</small>
          )}
          <DialogDescription className="sr-only">RillPay</DialogDescription>
        </div>
        <ModalLock.Provider value={setChildLocked}>
          <div className="drawer-body">{children}</div>
          {footer && <div className="drawer-footer">{footer}</div>}
        </ModalLock.Provider>
      </DrawerContent>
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
  useModalLock(pending);
  return (
    <>
      <div className="grid gap-2 text-sm">{children}</div>
      <div className="flex flex-wrap justify-end gap-2">
        <Button
          type="button"
          variant="outline"
          disabled={pending}
          onClick={close}
        >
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
