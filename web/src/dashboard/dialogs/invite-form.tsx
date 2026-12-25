import { useState } from "react";
import { Field, Submit } from "@/components/form";
import { Choice } from "@/components/menu";
import { t } from "@/i18n";
import type { Act } from "../act";

export function InviteForm({
  act,
  application,
}: {
  act: Act;
  application: string;
}) {
  const [role, setRole] = useState("Viewer");
  return (
    <Submit
      label="Create"
      action={(d) => act("invite", { ...d, role: role.toLowerCase() }, true)}
    >
      <div>
        <b>{application}</b>
        <p>{t("This account can only open this application.")}</p>
      </div>
      <Field name="name" label="Username" />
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
