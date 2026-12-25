import { useState } from "react";
import { ChevronDown } from "lucide-react";
import { chainName, NetworkIcon } from "@/components/asset-icon";
import { Field, Submit } from "@/components/form";
import { Menu } from "@/components/menu";
import { Button } from "@/components/ui/button";
import { t } from "@/i18n";
import type { Act } from "../act";

export function AssetForm({
  act,
  networks,
  initial,
}: {
  act: Act;
  networks: number[];
  initial: number;
}) {
  const [network, setNetwork] = useState(initial);
  return (
    <Submit
      label="Save"
      action={(d) =>
        act("add-asset", {
          ...d,
          chain: network,
        })
      }
    >
      <Menu
        trigger={
          <Button
            type="button"
            variant="outline"
            aria-label={t("Network")}
            className="justify-start"
          >
            <NetworkIcon chain={network} /> {chainName(network)}{" "}
            <ChevronDown className="ml-auto" />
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
      <Field name="symbol" label="Asset" />
      <Field name="contract" label="Contract Address" />
      <p>
        {t(
          "Only standard ERC-20 tokens are supported. Avoid transfer fees and rebasing.",
        )}
      </p>
      <Field
        name="min_deposit"
        label="Minimum Deposit"
        required={false}
        placeholder="0"
      />
    </Submit>
  );
}
