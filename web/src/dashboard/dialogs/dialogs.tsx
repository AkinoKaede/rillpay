import { Copy } from "@/components/address";
import { Field, Submit } from "@/components/form";
import { Confirm, Modal } from "@/components/modal";
import { t } from "@/i18n";
import { report } from "@/lib/errors";
import {
  CURRENCY_PATTERN,
  DECIMAL_PATTERN,
  NON_BLANK_PATTERN,
  normalizeCode,
  normalizeDecimal,
} from "@/lib/validation";
import type { Act } from "../act";
import { AssetForm } from "./asset-form";
import { InviteForm } from "./invite-form";

const credentials: Record<string, string> = {
  keyid: "Application ID",
  secret: "API Secret",
  webhookSecret: "Webhook Secret",
};
type Props = {
  modal: string;
  result: Record<string, string>;
  act: Act;
  networks: number[];
  application: string;
  show: (v: string) => void;
};
export function AdminDialog({
  modal,
  result,
  act,
  networks,
  application,
  show,
}: Props) {
  const close = () => show("");
  return (
    <Modal title={modal} close={close}>
      {modal === "Add Application" && (
        <Submit
          label="Create"
          close={close}
          action={(d) => act("applications", { name: d.name.trim() })}
        >
          <Field
            name="name"
            label="Name"
            maxLength={64}
            pattern={NON_BLANK_PATTERN}
          />
        </Submit>
      )}
      {modal === "Add Asset" && (
        <AssetForm
          act={act}
          networks={networks}
          initial={Number(result.chain) || networks[0]}
          close={close}
        />
      )}
      {modal === "Edit Minimum Deposit" && (
        <Submit
          label="Save"
          close={close}
          action={(d) =>
            act("asset-minimum", {
              id: result.id,
              amount: normalizeDecimal(d.amount) || "0",
            })
          }
        >
          <div className="pair">
            <span>{result.label}</span>
            <span>{result.unit}</span>
          </div>
          <Field
            name="amount"
            label="Minimum Deposit"
            initial={result.amount}
            required={false}
            inputMode="decimal"
            maxLength={60}
            pattern={DECIMAL_PATTERN}
            placeholder="0"
          />
        </Submit>
      )}
      {modal === "Remove Asset" && (
        <Confirm
          destructive
          label="Delete"
          action={() => act("remove-asset", { id: result.id })}
          close={() => show("")}
        >
          <b>{result.label}</b>
          <p>
            {t(
              "Customers can no longer pay with this asset. Transfers to addresses already issued are held for review.",
            )}
          </p>
        </Confirm>
      )}
      {modal === "Disable Application" && (
        <Confirm
          destructive
          label="Disable"
          action={() => act("settings", { enabled: false })}
          close={() => show("")}
        >
          <b>{application}</b>
          <p>
            {t(
              "The API, payment pages and dashboard actions stop at once. Customers with an open order can no longer pay. Funds already sent are still credited.",
            )}
          </p>
        </Confirm>
      )}
      {modal === "Switch to Fixed Rates" && (
        <Confirm
          destructive
          label="Switch"
          action={() => act("mode", { mode: "fixed", ttl: Number(result.ttl) })}
          close={() => show("")}
        >
          <p>
            {t(
              "Every application then uses only the rates you set for fixed mode. Customers cannot pay with an asset that has none.",
            )}
          </p>
        </Confirm>
      )}
      {["Close Order", "Close Deposit Account"].includes(modal) && (
        <Confirm
          destructive
          label={modal}
          action={() => act("cancel", { id: result.id })}
          close={() => show("")}
        >
          <b>{result.id}</b>
          <p>
            {t(
              "Customers can no longer pay. Funds that arrive later are held for review. This cannot be undone.",
            )}
          </p>
        </Confirm>
      )}
      {modal === "Remove Rate" && (
        <Confirm
          destructive
          label="Delete"
          action={() => act("remove-rate", result)}
          close={() => show("")}
        >
          <b>
            {result.fiat} → {result.coin}
          </b>
          <p>
            {t(
              "Customers cannot get a new quote for this pair until you set a rate again.",
            )}
          </p>
        </Confirm>
      )}
      {["Add Rate", "Edit Rate", "Set Fixed Rate"].includes(modal) && (
        <Submit
          label="Save"
          close={close}
          action={async (d) => {
            const fiat = normalizeCode(d.fiat ?? result.fiat);
            const coin = normalizeCode(d.coin ?? result.coin);
            const rate = normalizeDecimal(d.rate);
            if (fiat === coin || !(Number(rate) > 0)) {
              report(Error("INVALID_INPUT"));
              return;
            }
            await act("rate", { ...result, fiat, coin, rate });
          }}
        >
          {modal === "Add Rate" ? (
            <div className="split">
              <Field
                name="fiat"
                label="Currency"
                initial={result.fiat}
                maxLength={12}
                pattern={CURRENCY_PATTERN}
                spellCheck={false}
                className="uppercase"
              />
              <Field
                name="coin"
                label="Asset"
                placeholder="USDC"
                maxLength={12}
                pattern={CURRENCY_PATTERN}
                spellCheck={false}
                className="uppercase"
              />
            </div>
          ) : (
            <div className="pair">
              <span>1 {result.fiat}</span>
              <span>→</span>
              <span>{result.coin}</span>
            </div>
          )}
          <Field
            name="rate"
            label="Asset Units per Fiat Unit"
            initial={result.rate}
            inputMode="decimal"
            maxLength={60}
            pattern={DECIMAL_PATTERN}
            placeholder="1"
          />
        </Submit>
      )}
      {modal === "Create API Keys" && (
        <Confirm
          label="Create"
          action={() => act("keys", {}, true)}
          close={() => show("")}
        >
          <p>
            {t(
              "This creates an API secret for signing requests and a webhook secret for verifying events.",
            )}
          </p>
        </Confirm>
      )}
      {modal === "Replace API Secret" && (
        <Confirm
          destructive
          label="Replace"
          action={() => act("keys", { replace: "api" }, true)}
          close={() => show("")}
        >
          <p>
            {t(
              "Requests signed with the current secret fail immediately. The webhook secret stays the same.",
            )}
          </p>
        </Confirm>
      )}
      {modal === "Replace Webhook Secret" && (
        <Confirm
          destructive
          label="Replace"
          action={() => act("keys", { replace: "webhook" }, true)}
          close={() => show("")}
        >
          <p>
            {t(
              "Webhooks are signed with the new secret immediately, including retries. The API secret stays the same.",
            )}
          </p>
        </Confirm>
      )}
      {modal === "Credentials" && (
        <p>{t("Copy these now. They will not be shown again.")}</p>
      )}
      {modal === "Invite Link" && (
        <p>{t("Anyone with this link can join. It expires in 24 hours.")}</p>
      )}
      {["Credentials", "Invite Link"].includes(modal) &&
        Object.entries(result).map(([key, value]) => (
          <div key={key}>
            {modal === "Credentials" && (
              <small>{t(credentials[key] ?? key)}</small>
            )}
            <div className="address">
              <code>{value}</code>
              <Copy text={value} />
            </div>
          </div>
        ))}
      {modal === "Invite" && (
        <InviteForm act={act} application={application} close={close} />
      )}
    </Modal>
  );
}
