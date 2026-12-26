import { Monitor, Moon, Sun } from "lucide-react";
import { Menu } from "@/components/menu";
import { Button } from "@/components/ui/button";
import { t } from "@/i18n";
import { useTheme, type ThemePreference } from "@/lib/theme";

const options: {
  value: ThemePreference;
  label: () => string;
  icon: typeof Sun;
}[] = [
  { value: "system", label: () => t("System"), icon: Monitor },
  { value: "light", label: () => t("Light"), icon: Sun },
  { value: "dark", label: () => t("Dark"), icon: Moon },
];

export function ThemeToggle() {
  const { preference, resolved, setTheme } = useTheme();
  const ActiveIcon = resolved === "dark" ? Moon : Sun;
  return (
    <Menu
      trigger={
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t("Theme")}
          title={t("Theme")}
        >
          <ActiveIcon />
        </Button>
      }
      items={options.map(({ value, label, icon: OptionIcon }) => ({
        label: (
          <>
            <OptionIcon />
            {label()}
          </>
        ),
        active: preference === value,
        action: () => setTheme(value),
      }))}
    />
  );
}
