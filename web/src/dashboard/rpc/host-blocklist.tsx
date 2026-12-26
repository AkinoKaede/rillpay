import { Submit } from "@/components/form";
import { Textarea } from "@/components/ui/textarea";
import { t } from "@/i18n";
import type { Act } from "./node";

export function HostBlocklist({
  hosts,
  act,
  close,
}: {
  hosts: string[];
  act: Act;
  close?: () => void;
}) {
  return (
    <Submit
      label="Save"
      close={close}
      action={(values) =>
        act("blocklist", {
          hosts: values.hosts
            .split("\n")
            .map((host) => host.trim())
            .filter(Boolean),
        })
      }
    >
      <p>
        {t(
          "Endpoints whose host contains one of these are not discovered or added. Existing endpoints stay.",
        )}
      </p>
      <label>
        {t("Hosts, one per line")}
        <Textarea
          name="hosts"
          rows={8}
          spellCheck={false}
          defaultValue={hosts.join("\n")}
        />
      </label>
    </Submit>
  );
}
