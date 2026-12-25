import { useState, type ReactNode } from "react";
import { Ellipsis, FlaskConical, Plus, TriangleAlert } from "lucide-react";
import { QRCodeSVG } from "qrcode.react";
import { toast } from "sonner";
import { Address } from "@/components/address";
import { chainName } from "@/components/asset-icon";
import { Field, Submit } from "@/components/form";
import { Menu } from "@/components/menu";
import { Modal } from "@/components/modal";
import { Button } from "@/components/ui/button";
import { msg, t } from "@/i18n";
import { api } from "@/lib/api";
import { copy } from "@/lib/clipboard";
import { savedApplication } from "@/lib/application";
import { report } from "@/lib/errors";
import type { Asset, Checkout, Quote, User } from "@/lib/types";
import { MinimumProgress } from "./minimum-progress";
import { Countdown } from "./countdown";
import { TransactionSubmission } from "./transaction-submission";
import type { CheckoutState } from "./use-checkout";

const native = "0x" + "0".repeat(40);

export function TransferNotice({
  asset,
}: {
  asset: Pick<Asset, "symbol" | "chain" | "contract">;
}) {
  return (
    <div className="notice">
      <TriangleAlert size={16} />
      <p>
        {t(
          "Send only {asset} on {network}. Anything else may be delayed or lost.",
        )
          .replace("{asset}", asset.symbol)
          .replace("{network}", chainName(asset.chain))}
        {asset.contract === native &&
          " " + t("Use automatic gas estimation. A 21,000 gas limit may fail.")}
      </p>
    </div>
  );
}

export function TransferDetails({
  asset,
  quote,
}: {
  asset: Pick<Asset, "symbol" | "contract">;
  quote: Pick<Quote, "minimum" | "accumulated" | "remaining">;
}) {
  return (
    <div className="payment-terms">
      {asset.contract !== native && (
        <div className="pair">
          <span>{t("Contract Address")}</span>
          <span className="flex items-center">
            <Address value={asset.contract} />
          </span>
        </div>
      )}
      <MinimumProgress quote={quote} symbol={asset.symbol} />
    </div>
  );
}

type AddressMenuProps = {
  slot: number;
  changing: boolean;
  switchTo: (slot: number) => void;
  refresh: () => void;
  slots: Checkout["slots"];
  data: Pick<Checkout, "address_limit" | "next_address_at">;
};

export function AddressMenu({
  slot,
  slots,
  changing,
  switchTo,
  refresh,
  data,
}: AddressMenuProps) {
  return (
    <div className="pair recipient">
      <span>
        {t("Recipient Address")}
        {slots.length > 1 && " " + slot}
      </span>
      <Menu
        trigger={
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={t("Change Address")}
            disabled={changing}
          >
            <Ellipsis />
          </Button>
        }
        items={[
          ...slots.map((entry) => ({
            label: (
              <>
                {slots.length > 1 && (
                  <span>
                    {t("Address")} {entry.slot}
                  </span>
                )}
                <Address value={entry.address} copyable={false} />
              </>
            ),
            active: entry.slot === slot,
            action: () => switchTo(entry.slot),
          })),
          ...(slots.length < data.address_limit
            ? [
                {
                  label: (
                    <>
                      <Plus />
                      {t("Add Address")}
                      {data.next_address_at && (
                        <Countdown
                          until={data.next_address_at}
                          done={refresh}
                        />
                      )}
                    </>
                  ),
                  disabled: !!data.next_address_at,
                  action: () => switchTo(slots.length + 1),
                },
              ]
            : []),
        ]}
      />
    </div>
  );
}

/** Where to send one asset, for a payment and a deposit alike. */
export function AddressPanel({
  checkout: { token, refresh, slot, switchTo, changing },
  data,
  quote,
  asset,
  user,
  simulated = "",
  top,
}: {
  checkout: CheckoutState;
  data: Checkout;
  quote: Quote;
  asset: Asset;
  user?: User;
  /** Amount the owner's simulation starts with. */
  simulated?: string;
  top?: ReactNode;
}) {
  const [simulate, setSimulate] = useState(false);
  return (
    <div className="details">
      {top}
      <div className="qr">
        <QRCodeSVG
          level="Q"
          size={212}
          marginSize={4}
          value={quote.address}
          fgColor="#171717"
          title={quote.address}
        />
      </div>
      <AddressMenu
        slots={data.slots}
        {...{ slot, data, changing, switchTo, refresh }}
      />
      <div className="address">
        <Address value={quote.address} full copyable={false} />
      </div>
      <Button size="lg" className="w-full" onClick={() => copy(quote.address)}>
        {msg.copyAddress}
      </Button>
      <TransferNotice asset={asset} />
      <TransferDetails asset={asset} quote={quote} />
      <TransactionSubmission
        token={token}
        chain={asset.chain}
        refresh={refresh}
      />
      {!data.live && user?.role === "owner" && (
        <Button variant="outline" onClick={() => setSimulate(true)}>
          <FlaskConical />
          {t("Simulate Payment")}
        </Button>
      )}
      {simulate && (
        <Modal title="Simulate Payment" close={() => setSimulate(false)}>
          <Submit
            label="Simulate Payment"
            action={async (d) => {
              try {
                await api("simulate", {
                  ...d,
                  application_id: savedApplication(),
                  id: quote.id,
                });
                setSimulate(false);
                toast.success(t("Submitted"));
                refresh();
              } catch (e) {
                report(e);
              }
            }}
          >
            <Field
              name="amount"
              label={t("Amount") + " (" + asset.symbol + ")"}
              initial={simulated}
            />
          </Submit>
        </Modal>
      )}
    </div>
  );
}
