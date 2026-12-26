import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { chainName } from "@/components/asset-icon";
import { Submit } from "@/components/form";
import { FormChoice } from "@/components/menu";
import { Modal } from "@/components/modal";
import { t } from "@/i18n";
import { api } from "@/lib/api";
import { toast } from "sonner";
import networks from "../../../resources/networks.json";

type Props = { chain: number; refresh: () => void } & (
  | { token: string; session?: never }
  | { session: string; token?: never }
);

export function TransactionSubmission({
  token,
  session,
  chain,
  refresh,
}: Props) {
  const [open, setOpen] = useState(false);
  const [feedback, setFeedback] = useState("");
  async function submit(tx: string, network: string) {
    try {
      const reply = await api<{ status: string; confirmations: number }>(
        session
          ? "/api/widget/v1/deposit/transactions"
          : "/api/checkout/v1/" + token + "/transactions",
        {
          session,
          chain_id: Number(network),
          tx: tx.trim(),
        },
      );
      if (reply.status === "pending") {
        if (reply.confirmations > 0) {
          setOpen(false);
          refresh();
        } else {
          setFeedback(t("Pending"));
        }
        return;
      }
      toast.success(t(reply.status === "review" ? "Review" : "Confirmed"));
      setOpen(false);
      refresh();
    } catch (error) {
      const messages: Record<string, string> = {
        INVALID_TX: "Invalid Transaction ID",
        TX_NOT_FOUND: "Transaction Not Found",
        TX_FAILED: "Transaction Failed",
        TX_MISMATCH: "Payment Details Do Not Match",
        TOO_MANY_REQUESTS: "Try Again Later",
      };
      setFeedback(
        t(
          (error instanceof Error && messages[error.message]) ||
            "Try Again Later",
        ),
      );
    }
  }
  return (
    <>
      <Button
        type="button"
        variant="link"
        onClick={() => {
          setOpen(true);
          setFeedback("");
        }}
      >
        {t("Submit Transaction ID")}
      </Button>
      {open && (
        <Modal title="Submit Transaction ID" close={() => setOpen(false)}>
          <Submit
            label="Submit"
            close={() => setOpen(false)}
            action={(d) => submit(d.tx, d.chain)}
          >
            <label>
              {t("Network")}
              <FormChoice
                label="Network"
                name="chain"
                defaultValue={chain}
                options={networks.map(({ chain_id }) => chain_id)}
                format={chainName}
                onChange={() => setFeedback("")}
              />
            </label>
            <label>
              {t("Transaction ID")}
              <Input
                required
                autoComplete="off"
                name="tx"
                maxLength={66}
                spellCheck={false}
                placeholder="0x…"
                className="font-mono"
                onChange={() => setFeedback("")}
              />
            </label>
            {feedback && <p role="status">{feedback}</p>}
          </Submit>
        </Modal>
      )}
    </>
  );
}
