import type { ReactNode } from "react";
import { Check, ChevronDown } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { labeled, t } from "@/i18n";

export function Menu({
  trigger,
  items,
}: {
  trigger: ReactNode;
  items: {
    label: ReactNode;
    action: () => void;
    active?: boolean;
    disabled?: boolean;
  }[];
}) {
  return (
    // A modal menu hides the page from screen readers but leaves its buttons focusable.
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>{trigger}</DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="min-w-44">
        {items.map(({ label, action, active, disabled }, i) => (
          <DropdownMenuItem
            key={i}
            disabled={disabled}
            onSelect={action}
            className="gap-3 py-2"
          >
            {label}
            {active && <Check className="ml-auto" />}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
export function Choice({
  value,
  options,
  onChange,
  label,
}: {
  value: string;
  options: string[];
  onChange: (v: string) => void;
  label?: string;
}) {
  return (
    <Menu
      trigger={
        <Button
          type="button"
          className="justify-between"
          variant="outline"
          aria-label={label && labeled(label, t(value))}
        >
          {t(value)}
          <ChevronDown />
        </Button>
      }
      items={options.map((v) => ({
        label: t(v),
        active: value === v,
        action: () => {
          if (v !== value) onChange(v);
        },
      }))}
    />
  );
}
