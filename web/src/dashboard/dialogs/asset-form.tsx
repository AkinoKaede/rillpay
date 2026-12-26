import { useState } from "react";
import { ChevronDown } from "lucide-react";
import { chainName, NetworkIcon } from "@/components/asset-icon";
import { Field, Submit } from "@/components/form";
import { Menu } from "@/components/menu";
import { Button } from "@/components/ui/button";
import { t } from "@/i18n";
import {
  CONTRACT_PATTERN,
  CURRENCY_PATTERN,
  DECIMAL_PATTERN,
  normalizeCode,
  normalizeDecimal,
} from "@/lib/validation";
import type { Act } from "../act";

export function AssetForm({
  act,
  networks,
  initial,
  close,
}: {
  act: Act;
  networks: number[];
  initial: number;
  close?: () => void;
}) {
  const [network, setNetwork] = useState(initial);
  return (
    <Submit
      label="Save"
      close={close}
      action={(d) =>
        act("add-asset", {
          chain: network,
          symbol: normalizeCode(d.symbol),
          contract: d.contract.trim(),
          min_deposit: normalizeDecimal(d.min_deposit) || "0",
        })
      }
    >
      <label>
        {t("Network")}
        <Menu
          trigger={
            <Button
              type="button"
              variant="outline"
              aria-label={t("Network")}
              className="justify-start"
            >
              <NetworkIcon chain={network} /> {chainName(network)}{" "}
              <ChevronDown className="ms-auto" />
            </Button>
          }
          items={networks.map((id) => ({
            label: (
              <>
                <NetworkIcon chain={id} />
                {chainName(id)}
              </>
            ),
            active: network === id,
            action: () => setNetwork(id),
          }))}
        />
      </label>
      <Field
        name="symbol"
        label="Asset"
        maxLength={12}
        pattern={CURRENCY_PATTERN}
        spellCheck={false}
        placeholder="USDC"
        className="uppercase"
      />
      <Field
        name="contract"
        label="Contract Address"
        maxLength={42}
        pattern={CONTRACT_PATTERN}
        spellCheck={false}
        placeholder="0x…"
        className="font-mono"
      />
      <p>
        {t(
          "Only standard ERC-20 tokens are supported. Avoid transfer fees and rebasing.",
        )}
      </p>
      <Field
        name="min_deposit"
        label="Minimum Deposit"
        required={false}
        inputMode="decimal"
        maxLength={60}
        pattern={DECIMAL_PATTERN}
        placeholder="0"
      />
    </Submit>
  );
}
