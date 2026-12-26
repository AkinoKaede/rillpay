import { useState, type ComponentProps, type ReactNode } from "react";
import { Check, ChevronDown, Ellipsis } from "lucide-react";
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
            {active && <Check className="ms-auto" />}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function RowMenu({
  items,
  disabled,
}: {
  items: ComponentProps<typeof Menu>["items"];
  disabled?: boolean;
}) {
  return (
    <Menu
      trigger={
        <Button
          variant="ghost"
          size="icon"
          disabled={disabled}
          aria-label={t("More")}
        >
          <Ellipsis />
        </Button>
      }
      items={items}
    />
  );
}

type ChoiceOptions<T> = {
  options: T[];
  label?: string;
  format?: (value: T) => string;
  icon?: (value: T) => ReactNode;
};

export function Choice<T extends string | number>({
  value,
  options,
  onChange,
  label,
  format = (v) => t(String(v)),
  icon,
  disabled,
}: ChoiceOptions<T> & {
  value: T;
  onChange: (v: T) => void;
  disabled?: boolean;
}) {
  const text = format(value);
  return (
    <Menu
      trigger={
        <Button
          type="button"
          className="min-w-0 shrink justify-between"
          variant="outline"
          disabled={disabled}
          aria-label={label && labeled(label, text)}
        >
          <span className="flex min-w-0 items-center gap-2 truncate">
            {icon?.(value)}
            <span className="truncate">{text}</span>
          </span>
          <ChevronDown />
        </Button>
      }
      items={options.map((v) => ({
        label: icon ? (
          <span className="flex items-center gap-2">
            {icon(v)}
            <span>{format(v)}</span>
          </span>
        ) : (
          format(v)
        ),
        active: value === v,
        action: () => {
          if (v !== value) onChange(v);
        },
      }))}
    />
  );
}

export function FormChoice<T extends string | number>({
  name,
  defaultValue,
  onChange,
  ...props
}: ChoiceOptions<T> & {
  name: string;
  defaultValue: T;
  onChange?: (value: T) => void;
}) {
  const [value, setValue] = useState(defaultValue);
  return (
    <>
      <input type="hidden" name={name} value={value} />
      <Choice
        {...props}
        value={value}
        onChange={(next) => {
          setValue(next);
          onChange?.(next);
        }}
      />
    </>
  );
}
