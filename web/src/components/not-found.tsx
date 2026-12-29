import { ArrowLeft, Home } from "lucide-react";
import { Language } from "@/components/language";
import { Logo } from "@/components/logo";
import { ThemeToggle } from "@/components/theme-toggle";
import { Button } from "@/components/ui/button";
import { t } from "@/i18n";
import { useTitle } from "@/lib/use-title";

export function NotFound({ onHome }: { onHome: () => void }) {
  useTitle([t("Page Not Found")]);
  return (
    <div className="not-found">
      <header>
        <Logo />
        <div className="actions">
          <ThemeToggle />
          <Language />
        </div>
      </header>
      <main>
        <section className="not-found-card" aria-labelledby="not-found-title">
          <span className="not-found-code">404</span>
          <h1 id="not-found-title">{t("Page Not Found")}</h1>
          <p>
            {t(
              "The page you are looking for does not exist or may have moved.",
            )}
          </p>
          <div className="actions">
            <Button type="button" onClick={onHome}>
              <Home size={15} aria-hidden="true" />
              {t("Go Home")}
            </Button>
            {history.length > 1 && (
              <Button
                type="button"
                variant="outline"
                onClick={() => history.back()}
              >
                <ArrowLeft size={15} aria-hidden="true" />
                {t("Go Back")}
              </Button>
            )}
          </div>
        </section>
      </main>
    </div>
  );
}
