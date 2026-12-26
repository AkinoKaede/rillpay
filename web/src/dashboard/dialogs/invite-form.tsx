import { useState } from "react";
import { Field, Submit } from "@/components/form";
import { Choice } from "@/components/menu";
import { t } from "@/i18n";
import { USERNAME_PATTERN } from "@/lib/validation";
import type { Act } from "../act";

export function InviteForm({
  act,
  application,
  close,
}: {
  act: Act;
  application: string;
  close?: () => void;
}) {
  const [role, setRole] = useState("Viewer");
  return (
    <Submit
      label="Create"
      close={close}
      action={(d) =>
        act("invite", { name: d.name.trim(), role: role.toLowerCase() }, true)
      }
    >
      <div>
        <b>{application}</b>
        <p>{t("This account can only open this application.")}</p>
      </div>
      <Field
        name="name"
        label="Username"
        maxLength={64}
        pattern={USERNAME_PATTERN}
        autoComplete="off"
        spellCheck={false}
      />
      <label>
        {t("Role")}
        <Choice
          label="Role"
          value={role}
          onChange={setRole}
          options={["Viewer", "Operator"]}
        />
      </label>
    </Submit>
  );
}
