import { ChevronDown } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Menu } from "@/components/menu";
import { languages, locale, t } from "@/i18n";

const flags = import.meta.glob<string>(
  "../../node_modules/flag-icons/flags/4x3/{us,gb,cn,tw,ru,jp,kr}.svg",
  { query: "?url", eager: true, import: "default" },
);
function Flag({ code }: { code: string }) {
  return (
    <img
      className="flag"
      alt=""
      src={flags["../../node_modules/flag-icons/flags/4x3/" + code + ".svg"]}
    />
  );
}

export function Language() {
  return (
    <Menu
      trigger={
        <Button
          variant="ghost"
          className="language-button"
          aria-label={t("Language")}
          title={t("Language")}
        >
          <Flag code={languages[locale].flag} />
          <span>{languages[locale].label}</span>
          <ChevronDown />
        </Button>
      }
      items={Object.entries(languages).map(([key, v]) => ({
        label: (
          <>
            <Flag code={v.flag} />
            {v.label}
          </>
        ),
        active: key === locale,
        action: () => {
          localStorage.setItem("language", key);
          location.reload();
        },
      }))}
    />
  );
}
