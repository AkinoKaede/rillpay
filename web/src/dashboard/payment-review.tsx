import { useEffect, useState, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, Check, LoaderCircle } from "lucide-react";
import { toast } from "sonner";
import { Address } from "@/components/address";
import { chainName } from "@/components/asset-icon";
import { Modal } from "@/components/modal";
import { Badge } from "@/components/table";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { amount, date, t } from "@/i18n";
import { api } from "@/lib/api";
import { explain } from "@/lib/errors";
import { reviewReasons } from "@/lib/review-reasons";
import type { Dashboard, ReviewPreview } from "@/lib/types";
import { assetLabel } from "./asset-label";

type Payment = Dashboard["transfers"][number];

function Line({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
      <dt className="text-muted-foreground">{t(label)}</dt>
      <dd className="flex min-w-0 items-center gap-1 [overflow-wrap:anywhere]">
        {children}
      </dd>
    </div>
  );
}

function Effect({ preview: p }: { preview: ReviewPreview }) {
  const deposit = p.kind === "deposit";
  const waiting = p.accumulating || p.outcome === "deposit.accumulated";
  const total = (value: string) => amount(value, p.currency);
  if (!p.value || !p.after) return null;
  return (
    <div className="rounded-lg bg-muted/60 p-3" aria-live="polite">
      <dl className="grid gap-2 tabular-nums">
        <Line label="Converted Amount">{total(p.value)}</Line>
        {deposit ? (
          <Line label="Deposit Credit">
            <strong>{total(p.credit ?? "0")}</strong>
          </Line>
        ) : (
          <Line label="Order Total Received">
            <span className="flex flex-wrap items-center gap-2">
              {total(p.paid)} <ArrowRight size={14} />{" "}
              <strong>{total(p.after)}</strong>
            </span>
          </Line>
        )}
        {!deposit && (
          <Line label="Status After Confirmation">
            <Badge status={p.outcome === "payment.paid" ? "paid" : p.status} />
          </Line>
        )}
      </dl>
      {waiting && (
        <small className="mt-2 block">
          {t("This payment will accumulate until it qualifies for credit.")}
        </small>
      )}
      {p.outcome === "payment.excess" && (
        <small className="mt-2 block">
          {t(
            "This order is already paid. The payment will be recorded as excess.",
          )}
        </small>
      )}
    </div>
  );
}

export function PaymentReview({
  payment,
  applicationId,
  data,
  close,
}: {
  payment: Payment;
  applicationId: string;
  data: Dashboard;
  close: () => void;
}) {
  const client = useQueryClient();
  const { resolution, chain, tx, idx, order_id: id } = payment;
  const target = { application_id: applicationId, id, chain, tx, idx };
  const [ignoring, setIgnoring] = useState(false);
  const [input, setInput] = useState<string>();
  const [rate, setRate] = useState<string>();
  useEffect(() => {
    const timer = window.setTimeout(() => setRate(input), 300);
    return () => window.clearTimeout(timer);
  }, [input]);
  const valid =
    input === undefined || (/^\d*\.?\d*$/.test(input) && /[1-9]/.test(input));
  const query = useQuery({
    queryKey: ["review-preview", target, rate],
    queryFn: () => api<ReviewPreview>("review-preview", { ...target, rate }),
    enabled: !resolution && valid && input === rate,
    placeholderData: (previous) => previous,
    retry: false,
    gcTime: 0,
    refetchOnWindowFocus: false,
  });
  const preview = resolution
    ? (resolution.preview ?? resolution.order)
    : query.data;
  const reason = resolution?.reason ?? preview?.reason ?? payment.reason;
  const busy = query.isFetching || input !== rate || query.isPlaceholderData;
  const ready = valid && !busy && !query.error && !!preview?.outcome;
  const refresh = () =>
    client.invalidateQueries({ queryKey: ["overview", applicationId] });
  const submit = useMutation({
    mutationFn: (decision: "ignore" | "confirm") =>
      api("review-payment", {
        ...target,
        decision,
        ...(decision === "confirm" ? { rate, preview } : {}),
      }),
    onSuccess: (_, decision) => {
      toast.success(
        t(decision === "ignore" ? "Payment Ignored" : "Payment Confirmed"),
      );
      close();
    },
    onSettled: refresh,
  });
  const error = submit.error ?? query.error;
  const resolved = error?.message === "REVIEW_RESOLVED";
  const changed = error?.message === "REVIEW_CHANGED";
  const contract = preview?.contract ?? payment.contract;
  return (
    <Modal
      title={resolution ? "Review Details" : "Review Payment"}
      close={() => !submit.isPending && close()}
    >
      <div className="grid min-w-0 gap-4 text-sm [overflow-wrap:anywhere]">
        <div className="flex flex-wrap items-center justify-between gap-3">
          {payment.asset ? assetLabel(data, payment.asset) : chainName(chain)}
          <div className="text-end">
            <strong className="text-xl tabular-nums">
              {payment.amount && preview?.token
                ? amount(payment.amount, preview.token)
                : (payment.amount ??
                  t("{amount} Base Units", { amount: payment.units ?? "—" }))}
            </strong>
            <small className="block">{date(payment.observed)}</small>
          </div>
        </div>
        <dl className="grid gap-2 border-y py-3">
          {reason && (
            <Line label="Reason">
              <b>{t(reviewReasons[reason] ?? "Review")}</b>
            </Line>
          )}
          <Line label={id.startsWith("dep") ? "Account" : "Order"}>
            <span className="text-end">
              {preview?.reference && preview.reference !== id && (
                <b className="block">{preview.reference}</b>
              )}
              {id}
            </span>
          </Line>
          {preview && (
            <Line label={resolution ? "Status Before Review" : "Status"}>
              {preview.kind === "payment" &&
                amount(preview.due, preview.currency)}
              <Badge status={preview.status} />
            </Line>
          )}
          <Line label="Transaction">
            <Address value={tx} />
            {idx >= 0 && <small title={t("Log Index")}>#{idx}</small>}
          </Line>
          <Line label="Recipient Address">
            <Address value={payment.address} />
          </Line>
          {contract && !/^0x0+$/.test(contract) && (
            <Line label="Token Contract">
              <Address value={contract} />
            </Line>
          )}
        </dl>
        {resolution && (
          <dl className="grid gap-2">
            <Line label="Reviewed By">{resolution.by}</Line>
            <Line label={resolution.preview ? "Confirmed" : "Ignored"}>
              {date(resolution.at)}
            </Line>
          </dl>
        )}
        {!resolution && query.isPending && !preview && (
          <LoaderCircle
            aria-label={t("Loading")}
            className="mx-auto animate-spin"
          />
        )}
        {ignoring ? (
          <p className="notice">
            {t(
              "Keep this transaction in history and remove it from review without crediting it?",
            )}
          </p>
        ) : preview?.blocked ? (
          <p className="notice">
            {t(
              "Only recognized assets allowed for this order can be credited.",
            )}
          </p>
        ) : (
          preview && (
            <>
              {preview.editable && !resolution ? (
                <label className="grid gap-1.5">
                  {t("Rate for This Payment")}
                  <span className="flex flex-wrap items-center gap-2">
                    1 {preview.currency} =
                    <Input
                      className="min-w-24 flex-1 tabular-nums"
                      aria-label={t("Rate")}
                      autoComplete="off"
                      inputMode="decimal"
                      maxLength={60}
                      value={input ?? preview.rate ?? ""}
                      placeholder={t("Enter Rate")}
                      disabled={submit.isPending}
                      aria-invalid={!valid}
                      onChange={(e) => {
                        submit.reset();
                        setInput(e.target.value.trim().replace(",", "."));
                      }}
                    />
                    {preview.token}
                  </span>
                  {!valid && (
                    <small role="alert">{t("Enter a valid amount.")}</small>
                  )}
                </label>
              ) : (
                preview.rate &&
                preview.token && (
                  <dl>
                    <Line label="Rate">
                      1 {preview.currency} ={" "}
                      {amount(preview.rate, preview.token)}
                    </Line>
                  </dl>
                )
              )}
              {busy && valid && (
                <LoaderCircle
                  className="mx-auto animate-spin"
                  aria-label={t("Loading")}
                />
              )}
              {ready && <Effect preview={preview} />}
            </>
          )
        )}
        {error && (
          <div className="notice flex-wrap" role="alert">
            {resolved
              ? t("This payment has already been reviewed.")
              : changed
                ? t(
                    "The order or rate changed. Refresh and check the amounts again.",
                  )
                : explain(error)}
            {resolved ? (
              <Button
                variant="outline"
                size="sm"
                onClick={() => {
                  void refresh();
                  close();
                }}
              >
                {t("Close")}
              </Button>
            ) : (
              <Button
                variant="outline"
                size="sm"
                onClick={() => {
                  submit.reset();
                  void query.refetch();
                }}
              >
                {t("Retry")}
              </Button>
            )}
          </div>
        )}
        {!resolution && !resolved && (
          <div className="flex flex-wrap items-center justify-end gap-2">
            {ignoring ? (
              <>
                <Button
                  variant="outline"
                  disabled={submit.isPending}
                  onClick={() => setIgnoring(false)}
                >
                  {t("Cancel")}
                </Button>
                <Button
                  variant="destructive"
                  disabled={submit.isPending}
                  onClick={() => submit.mutate("ignore")}
                >
                  {submit.isPending && (
                    <LoaderCircle className="animate-spin" />
                  )}
                  {t("Confirm Ignore")}
                </Button>
              </>
            ) : (
              <>
                <Button
                  variant="outline"
                  disabled={!preview || submit.isPending}
                  onClick={() => setIgnoring(true)}
                >
                  {t("Ignore")}
                </Button>
                {!preview?.blocked && (
                  <Button
                    disabled={!ready || changed || submit.isPending}
                    onClick={() => submit.mutate("confirm")}
                  >
                    {submit.isPending ? (
                      <LoaderCircle className="animate-spin" />
                    ) : (
                      <Check />
                    )}
                    {t(
                      preview?.accumulating ||
                        preview?.outcome === "deposit.accumulated"
                        ? "Confirm Accumulation"
                        : "Confirm Credit",
                    )}
                  </Button>
                )}
              </>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
}
