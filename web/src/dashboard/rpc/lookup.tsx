import { useState } from "react";
import { Address } from "@/components/address";
import { Field, Submit } from "@/components/form";
import { Badge } from "@/components/table";
import { t } from "@/i18n";
import { api } from "@/lib/api";
import { report } from "@/lib/errors";

// Block number and status are hex quantities, exactly as the node sent them.
type Reply = {
  provider: string;
  found: boolean;
  block: string | null;
  hash: string | null;
  status: string | null;
};
function outcome({ found, status }: Reply) {
  if (!found) return "Not Found";
  if (!status) return "unknown";
  return Number(status) === 1 ? "succeeded" : "failed";
}

/** Asks up to two providers for the same transaction, so their answers can be compared. */
export function Lookup({ chain }: { chain: number }) {
  const [replies, setReplies] = useState<Reply[]>([]);
  return (
    <>
      <Submit
        label="Diagnose"
        action={async ({ hash }) => {
          setReplies([]);
          try {
            const { results } = await api<{ results: Reply[] }>("rpc-lookup", {
              chain,
              hash: hash.trim(),
            });
            setReplies(results);
          } catch (error) {
            report(error);
          }
        }}
      >
        <Field
          name="hash"
          label="Transaction ID"
          autoComplete="off"
          maxLength={66}
          spellCheck={false}
          placeholder="0x…"
          className="font-mono"
        />
      </Submit>
      <div role="status" className="lookup">
        {replies.map((reply) => (
          <section key={reply.provider}>
            <div className="pair">
              <b>{reply.provider}</b>
              <Badge status={outcome(reply)} />
            </div>
            {reply.block && (
              <div className="pair">
                <span>{t("Block")}</span>
                <span>{Number(reply.block)}</span>
              </div>
            )}
            {reply.hash && (
              <div className="pair">
                <span>{t("Block Hash")}</span>
                <span className="flex items-center gap-1">
                  <Address value={reply.hash} />
                </span>
              </div>
            )}
          </section>
        ))}
      </div>
    </>
  );
}
