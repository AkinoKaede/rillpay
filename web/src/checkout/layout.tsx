import type { ReactNode } from "react";
import { ArrowLeft, FlaskConical } from "lucide-react";
import { Language } from "@/components/language";
import { Logo } from "@/components/logo";
import { ThemeToggle } from "@/components/theme-toggle";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { embeddedPayment } from "@/lib/embed";
import { t } from "@/i18n";

export function Layout({
  children,
  openDashboard,
}: {
  children: ReactNode;
  openDashboard?: () => void;
}) {
  return (
    <main className={"checkout " + (embeddedPayment ? "embedded" : "")}>
      <header>
        <Logo />
        <div className="actions">
          {openDashboard && (
            <Button variant="ghost" size="sm" onClick={openDashboard}>
              <ArrowLeft />
              {t("Dashboard")}
            </Button>
          )}
          <ThemeToggle />
          <Language />
        </div>
      </header>
      <section className="pay-card">{children}</section>
    </main>
  );
}

export function Head({
  title = "RillPay",
  testnet = false,
  children,
}: {
  title?: string;
  testnet?: boolean;
  children?: ReactNode;
}) {
  return (
    <div className="pay-head">
      {testnet && (
        <div className="eyebrow">
          <FlaskConical size={14} />
          {t("Local Testnet")}
        </div>
      )}
      <h1>{title}</h1>
      {children}
    </div>
  );
}

/** Keeps the height of an address panel while one loads. */
export function LoadingAddress({ compact = false }: { compact?: boolean }) {
  return (
    <div
      className={"details loading-quote" + (compact ? " compact" : "")}
      role="status"
    >
      <span className="sr-only">{t("Loading")}</span>
      {!compact && <Skeleton className="mx-auto h-7 w-40" />}
      <div className="qr motion-safe:animate-pulse" />
      <Skeleton className="h-12 w-full" />
      <Skeleton className="h-10 w-full" />
    </div>
  );
}
