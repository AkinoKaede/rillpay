const outcomes: Record<string, string> = {
  sweep: "Submitted",
  cancel: "Closed",
  "remove-asset": "Deleted",
  "add-asset": "Asset added. Turn it on to accept payments with it.",
  applications: "Application created. Create its API keys to connect it.",
  "user-register-finish": "Saved",
  "user-update": "Saved",
  "user-reset-mfa": "Two-factor authentication reset.",
  "user-key-revoke": "Revoked",
  "role-save": "Saved",
};

/** Says what a finished admin operation did. */
export function outcome(op: string, payload: Record<string, unknown>) {
  if (op === "remove-rate" && payload.mode === "fixed") return "Deleted";
  if (typeof payload.enabled === "boolean")
    return payload.enabled ? "Enabled" : "Disabled";
  return outcomes[op] ?? "Saved";
}
