import { useEffect, useRef, type ReactNode } from "react";
import { Search } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { t } from "@/i18n";

export function ListSearch({
  search,
  hint,
  navigate,
  children,
}: {
  search: string;
  hint: string;
  navigate: (value: string) => void;
  children?: ReactNode;
}) {
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (input.current) input.current.value = search;
  }, [search]);

  return (
    <form
      className="toolbar"
      role="search"
      onSubmit={(event) => {
        event.preventDefault();
        const field = input.current!;
        field.value = field.value.trim();
        navigate(field.value);
      }}
    >
      <Input
        ref={input}
        type="search"
        name="search"
        maxLength={128}
        defaultValue={search}
        autoComplete="off"
        spellCheck={false}
        aria-label={t(hint)}
        placeholder={t(hint)}
        onChange={(event) => {
          if (!event.target.value && search) navigate("");
        }}
      />
      <Button type="submit" variant="outline">
        <Search />
        {t("Search")}
      </Button>
      {children}
    </form>
  );
}
