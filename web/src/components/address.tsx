import { useEffect, useState } from "react";
import { Check, Copy as CopyIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { t } from "@/i18n";
import { copy, shorten } from "@/lib/clipboard";

export function Copy({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(timer);
  }, [copied]);
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      className="copy-trigger"
      data-copied={copied ? "true" : "false"}
      aria-label={t("Copy")}
      type="button"
      onClick={async () => setCopied(await copy(text))}
    >
      <span className="icon-swap" aria-hidden="true">
        <CopyIcon className="icon-idle" />
        <Check className="icon-done" />
      </span>
    </Button>
  );
}

// The API sends EIP-55 checksummed addresses. Keep their case and never reformat the copied text.
export function Address({
  value,
  full = false,
  copyable = true,
}: {
  value: string;
  full?: boolean;
  copyable?: boolean;
}) {
  return (
    <>
      {full ? (
        // Unbroken, with the same ends emphasised that the short form shows.
        <code className="full-address">
          <b>{value.slice(0, 8)}</b>
          {value.slice(8, -6)}
          <b>{value.slice(-6)}</b>
        </code>
      ) : (
        <code title={value}>{shorten(value)}</code>
      )}
      {copyable && <Copy text={value} />}
    </>
  );
}
