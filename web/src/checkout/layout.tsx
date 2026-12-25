import type { ReactNode } from "react";
import { FlaskConical } from "lucide-react";
import { Language } from "@/components/language";
import { Logo } from "@/components/logo";
import { Skeleton } from "@/components/ui/skeleton";
import { embeddedPayment } from "@/lib/embed";
import { t } from "@/i18n";

export function Layout({ children }: { children: ReactNode }) {
  return (
    <main className={"checkout " + (embeddedPayment ? "embedded" : "")}>
      <header>
        <Logo />
        <Language />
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
export function LoadingAddress() {
  return (
    <div className="details loading-quote" role="status">
      <span className="sr-only">{t("Loading")}</span>
      <Skeleton className="mx-auto h-7 w-40" />
      <div className="qr motion-safe:animate-pulse" />
      <Skeleton className="h-12 w-full" />
      <Skeleton className="h-10 w-full" />
    </div>
  );
}
