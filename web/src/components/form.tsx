import { useState, type ComponentProps, type ReactNode } from "react";
import { LoaderCircle } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { t } from "@/i18n";

export function Field({
  label,
  name,
  initial = "",
  type = "text",
  required = true,
  ...props
}: {
  label: string;
  name: string;
  initial?: string;
} & ComponentProps<typeof Input>) {
  return (
    <label>
      {t(label)}
      <Input
        required={required}
        type={type}
        name={name}
        defaultValue={initial}
        {...props}
      />
    </label>
  );
}
export function Submit({
  label,
  action,
  children,
  destructive = false,
  close,
}: {
  label: string;
  destructive?: boolean;
  /** Adds a Cancel button. */
  close?: () => void;
  action: (values: Record<string, string>) => Promise<unknown>;
  children: ReactNode;
}) {
  const [pending, setPending] = useState(false);
  const submit = (
    <Button
      disabled={pending}
      type="submit"
      variant={destructive ? "destructive" : "default"}
    >
      {pending && <LoaderCircle className="animate-spin" />}
      {t(label)}
    </Button>
  );
  return (
    <form
      onSubmit={async (e) => {
        e.preventDefault();
        setPending(true);
        try {
          await action(
            Object.fromEntries(new FormData(e.currentTarget)) as Record<
              string,
              string
            >,
          );
        } finally {
          setPending(false);
        }
      }}
    >
      {children}
      {close ? (
        <div className="flex flex-wrap justify-end gap-2">
          <Button type="button" variant="outline" onClick={close}>
            {t("Cancel")}
          </Button>
          {submit}
        </div>
      ) : (
        submit
      )}
    </form>
  );
}
