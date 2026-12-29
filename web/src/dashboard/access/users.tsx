import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  KeyRound,
  LoaderCircle,
  Plus,
  ShieldAlert,
  UserPlus,
} from "lucide-react";
import { toast } from "sonner";
import { Copy } from "@/components/address";
import { ErrorState } from "@/components/error-state";
import { LoadingRows } from "@/components/loading";
import { Choice, RowMenu } from "@/components/menu";
import { Confirm, Drawer, Modal } from "@/components/modal";
import { Badge, Table } from "@/components/table";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { date, t } from "@/i18n";
import { opaqueAdminRegister } from "@/auth/sign-in";
import { api } from "@/lib/api";
import { report } from "@/lib/errors";
import {
  ACTION_LABELS,
  can,
  formatRoleName,
  groupPermissions,
} from "@/lib/permissions";
import type {
  AccessUser,
  AdminApiKey,
  Application,
  PermissionMeta,
  RoleSummary,
  User,
} from "@/lib/types";
import { USERNAME_PATTERN } from "@/lib/validation";

type ModalState =
  | { kind: "create"; parentName?: string }
  | { kind: "invite" }
  | { kind: "invite-link"; url: string; name: string }
  | { kind: "edit"; target: AccessUser }
  | { kind: "reset-password"; target: AccessUser }
  | { kind: "reset-mfa"; target: AccessUser }
  | null;

function ApplicationPicker({
  actor,
  applications,
  allApplications,
  setAllApplications,
  selectedIds,
  setSelectedIds,
}: {
  actor: User;
  applications: Application[];
  allApplications: boolean;
  setAllApplications: (v: boolean) => void;
  selectedIds: string[];
  setSelectedIds: (v: string[]) => void;
}) {
  const toggleApp = (id: string) => {
    setSelectedIds(
      selectedIds.includes(id)
        ? selectedIds.filter((item) => item !== id)
        : [...selectedIds, id],
    );
  };
  return (
    <div className="grid gap-2">
      <span className="text-[13px] font-medium text-foreground">
        {t("Applications")}
      </span>
      {actor.all_applications && (
        <label className="pair">
          <span>{t("All Applications")}</span>
          <Switch
            checked={allApplications}
            onCheckedChange={setAllApplications}
          />
        </label>
      )}
      {!allApplications && (
        <div className="access-check-list">
          {applications.map((app) => (
            <label key={app.id} className="access-check-item">
              <input
                type="checkbox"
                checked={selectedIds.includes(app.id)}
                onChange={() => toggleApp(app.id)}
              />
              <span className="min-w-0 truncate">{app.name}</span>
              <code className="ms-auto text-xs text-muted-foreground">
                {app.id}
              </code>
            </label>
          ))}
        </div>
      )}
    </div>
  );
}

function CreateUserForm({
  actor,
  applications,
  roles,
  parentName,
  onDone,
  close,
}: {
  actor: User;
  applications: Application[];
  roles: RoleSummary[];
  parentName?: string;
  onDone: () => Promise<void>;
  close: () => void;
}) {
  const [name, setName] = useState("");
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [independent, setIndependent] = useState(
    !parentName && actor.can_create_independent_users,
  );
  const availableRoles = useMemo(
    () => roles.filter((r) => independent || r.id !== "owner"),
    [roles, independent],
  );
  const defaultRole =
    availableRoles.find((r) => r.id === "viewer")?.id ??
    availableRoles[0]?.id ??
    "viewer";
  const [role, setRole] = useState(defaultRole);
  const effectiveRole = availableRoles.some((r) => r.id === role)
    ? role
    : defaultRole;
  const [allApplications, setAllApplications] = useState(
    actor.all_applications,
  );
  const [selectedIds, setSelectedIds] = useState<string[]>(() =>
    actor.all_applications ? [] : applications.slice(0, 1).map((app) => app.id),
  );
  const [pending, setPending] = useState(false);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (password.length < 12) {
      report(new Error("SHORT_PASSWORD"));
      return;
    }
    if (password !== confirm) {
      toast.error(t("Passwords do not match."));
      return;
    }
    if (!allApplications && selectedIds.length === 0) {
      report(new Error("NO_APPLICATION_SELECTED"));
      return;
    }
    setPending(true);
    try {
      await opaqueAdminRegister(
        {
          mode: "create",
          name: name.trim(),
          role: effectiveRole,
          independent: parentName ? false : independent,
          parent_name: parentName ?? undefined,
          all_applications: allApplications,
          application_ids: allApplications ? [] : selectedIds,
        },
        password,
      );
      toast.success(t("User created."));
      await onDone();
      close();
    } catch (err) {
      report(err);
    } finally {
      setPending(false);
    }
  }

  return (
    <form className="grid gap-4" onSubmit={submit}>
      {parentName && (
        <div className="notice">
          <span>{t("Subuser of {parent}", { parent: parentName })}</span>
        </div>
      )}
      <label className="grid gap-1.5">
        <span>{t("Username")}</span>
        <Input
          name="name"
          value={name}
          onChange={(e) => setName(e.target.value)}
          required
          maxLength={64}
          pattern={USERNAME_PATTERN}
          autoComplete="off"
          spellCheck={false}
        />
      </label>
      <label className="grid gap-1.5">
        <span>{t("Password")}</span>
        <Input
          name="password"
          type="password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          required
          minLength={12}
          placeholder={t("At Least 12 Characters")}
          autoComplete="new-password"
        />
      </label>
      <label className="grid gap-1.5">
        <span>{t("Confirm Password")}</span>
        <Input
          name="confirm"
          type="password"
          value={confirm}
          onChange={(e) => setConfirm(e.target.value)}
          required
          minLength={12}
          placeholder={t("At Least 12 Characters")}
          autoComplete="new-password"
        />
      </label>
      {!parentName && actor.can_create_independent_users && (
        <label className="pair">
          <span>{t("Independent User")}</span>
          <Switch checked={independent} onCheckedChange={setIndependent} />
        </label>
      )}
      <label className="grid gap-1.5">
        <span>{t("Role")}</span>
        <Choice
          label="Role"
          value={effectiveRole}
          options={availableRoles.map((r) => r.id)}
          format={(id) => {
            const match = availableRoles.find((r) => r.id === id);
            return formatRoleName(id, match?.display_name ?? id, t);
          }}
          onChange={setRole}
        />
      </label>
      <ApplicationPicker
        actor={actor}
        applications={applications}
        allApplications={allApplications}
        setAllApplications={setAllApplications}
        selectedIds={selectedIds}
        setSelectedIds={setSelectedIds}
      />
      <div className="flex flex-wrap justify-end gap-2 pt-2">
        <Button
          type="button"
          variant="outline"
          disabled={pending}
          onClick={close}
        >
          {t("Cancel")}
        </Button>
        <Button type="submit" disabled={pending}>
          {pending && <LoaderCircle className="animate-spin" />}
          {t("Create")}
        </Button>
      </div>
    </form>
  );
}

function InviteUserForm({
  actor,
  applications,
  roles,
  onCreated,
  close,
}: {
  actor: User;
  applications: Application[];
  roles: RoleSummary[];
  onCreated: (url: string, name: string) => void;
  close: () => void;
}) {
  const [name, setName] = useState("");
  const [independent, setIndependent] = useState(false);
  const availableRoles = useMemo(
    () => roles.filter((r) => independent || r.id !== "owner"),
    [roles, independent],
  );
  const defaultRole =
    availableRoles.find((r) => r.id === "viewer")?.id ??
    availableRoles[0]?.id ??
    "viewer";
  const [role, setRole] = useState(defaultRole);
  const effectiveRole = availableRoles.some((r) => r.id === role)
    ? role
    : defaultRole;
  const [allApplications, setAllApplications] = useState(
    actor.all_applications,
  );
  const [selectedIds, setSelectedIds] = useState<string[]>(() =>
    actor.all_applications ? [] : applications.slice(0, 1).map((app) => app.id),
  );
  const [pending, setPending] = useState(false);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!allApplications && selectedIds.length === 0) {
      report(new Error("NO_APPLICATION_SELECTED"));
      return;
    }
    setPending(true);
    try {
      const res = await api<{ url: string }>("invite", {
        name: name.trim(),
        role: effectiveRole,
        independent,
        all_applications: allApplications,
        application_ids: allApplications ? [] : selectedIds,
      });
      onCreated(res.url, name.trim());
    } catch (err) {
      report(err);
    } finally {
      setPending(false);
    }
  }

  return (
    <form className="grid gap-4" onSubmit={submit}>
      <label className="grid gap-1.5">
        <span>{t("Username")}</span>
        <Input
          name="name"
          value={name}
          onChange={(e) => setName(e.target.value)}
          required
          maxLength={64}
          pattern={USERNAME_PATTERN}
          autoComplete="off"
          spellCheck={false}
        />
      </label>
      {actor.can_create_independent_users && (
        <label className="pair">
          <span>{t("Independent User")}</span>
          <Switch checked={independent} onCheckedChange={setIndependent} />
        </label>
      )}
      <label className="grid gap-1.5">
        <span>{t("Role")}</span>
        <Choice
          label="Role"
          value={effectiveRole}
          options={availableRoles.map((r) => r.id)}
          format={(id) => {
            const match = availableRoles.find((r) => r.id === id);
            return formatRoleName(id, match?.display_name ?? id, t);
          }}
          onChange={setRole}
        />
      </label>
      <ApplicationPicker
        actor={actor}
        applications={applications}
        allApplications={allApplications}
        setAllApplications={setAllApplications}
        selectedIds={selectedIds}
        setSelectedIds={setSelectedIds}
      />
      <div className="flex flex-wrap justify-end gap-2 pt-2">
        <Button
          type="button"
          variant="outline"
          disabled={pending}
          onClick={close}
        >
          {t("Cancel")}
        </Button>
        <Button type="submit" disabled={pending}>
          {pending && <LoaderCircle className="animate-spin" />}
          {t("Create Invite")}
        </Button>
      </div>
    </form>
  );
}

function EditUserForm({
  actor,
  target,
  applications,
  roles,
  onDone,
  close,
}: {
  actor: User;
  target: AccessUser;
  applications: Application[];
  roles: RoleSummary[];
  onDone: () => Promise<void>;
  close: () => void;
}) {
  const isSelf = target.name === actor.name;
  const isSubuser = target.parent_name !== null;
  const [enabled, setEnabled] = useState(target.enabled);
  const [passwordEnabled, setPasswordEnabled] = useState(
    target.password_enabled,
  );
  const [apiKeyEnabled, setApiKeyEnabled] = useState(target.api_key_enabled);
  const [role, setRole] = useState(target.role);
  const [allApplications, setAllApplications] = useState(
    target.all_applications,
  );
  const [selectedIds, setSelectedIds] = useState<string[]>(
    target.application_ids,
  );
  const [pending, setPending] = useState(false);

  const roleOptions = useMemo(() => {
    const filtered = roles.filter((r) => !isSubuser || r.id !== "owner");
    if (!filtered.some((r) => r.id === target.role)) {
      return [
        {
          id: target.role,
          display_name: target.role_display_name,
          builtin: false,
          permissions: [],
        },
        ...filtered,
      ];
    }
    return filtered;
  }, [roles, isSubuser, target.role, target.role_display_name]);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!allApplications && selectedIds.length === 0) {
      report(new Error("NO_APPLICATION_SELECTED"));
      return;
    }
    setPending(true);
    try {
      const payload: Record<string, unknown> = {
        name: target.name,
        enabled,
        password_enabled: passwordEnabled,
        api_key_enabled: apiKeyEnabled,
        all_applications: allApplications,
        application_ids: allApplications ? [] : selectedIds,
      };
      if (!isSelf && role !== target.role) {
        payload.role = role;
      }
      await api("user-update", payload);
      toast.success(t("Saved"));
      await onDone();
      close();
    } catch (err) {
      report(err);
    } finally {
      setPending(false);
    }
  }

  return (
    <form className="grid gap-4" onSubmit={submit}>
      <div className="grid gap-0.5">
        <b>{target.name}</b>
        {target.parent_name && (
          <small className="text-muted-foreground">
            {t("Subuser of {parent}", { parent: target.parent_name })}
          </small>
        )}
      </div>
      <label className="pair">
        <span>{t("Enabled")}</span>
        <Switch checked={enabled} onCheckedChange={setEnabled} />
      </label>
      <label className="grid gap-1.5">
        <span>{t("Role")}</span>
        <Choice
          label="Role"
          disabled={isSelf}
          value={role}
          options={roleOptions.map((r) => r.id)}
          format={(id) => {
            const match = roleOptions.find((r) => r.id === id);
            return formatRoleName(id, match?.display_name ?? id, t);
          }}
          onChange={setRole}
        />
        {isSelf && (
          <small className="text-muted-foreground">
            {t("You cannot change your own role.")}
          </small>
        )}
      </label>
      <label className="pair">
        <span>{t("Password Login")}</span>
        <Switch
          checked={passwordEnabled}
          onCheckedChange={setPasswordEnabled}
        />
      </label>
      <label className="pair">
        <span>{t("API Key Access")}</span>
        <Switch checked={apiKeyEnabled} onCheckedChange={setApiKeyEnabled} />
      </label>
      <ApplicationPicker
        actor={actor}
        applications={applications}
        allApplications={allApplications}
        setAllApplications={setAllApplications}
        selectedIds={selectedIds}
        setSelectedIds={setSelectedIds}
      />
      <div className="flex flex-wrap justify-end gap-2 pt-2">
        <Button
          type="button"
          variant="outline"
          disabled={pending}
          onClick={close}
        >
          {t("Cancel")}
        </Button>
        <Button type="submit" disabled={pending}>
          {pending && <LoaderCircle className="animate-spin" />}
          {t("Save")}
        </Button>
      </div>
    </form>
  );
}

function ResetPasswordForm({
  target,
  onDone,
  close,
}: {
  target: AccessUser;
  onDone: () => Promise<void>;
  close: () => void;
}) {
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [pending, setPending] = useState(false);

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (password.length < 12) {
      report(new Error("SHORT_PASSWORD"));
      return;
    }
    if (password !== confirm) {
      toast.error(t("Passwords do not match."));
      return;
    }
    setPending(true);
    try {
      await opaqueAdminRegister({ mode: "reset", name: target.name }, password);
      toast.success(t("Password reset. Active sessions have been signed out."));
      await onDone();
      close();
    } catch (err) {
      report(err);
    } finally {
      setPending(false);
    }
  }

  return (
    <form className="grid gap-4" onSubmit={submit}>
      <p className="text-sm text-muted-foreground">
        {t(
          "Set a new password for {name}. Their active sessions end immediately.",
          {
            name: target.name,
          },
        )}
      </p>
      <label className="grid gap-1.5">
        <span>{t("New Password")}</span>
        <Input
          name="password"
          type="password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          required
          minLength={12}
          placeholder={t("At Least 12 Characters")}
          autoComplete="new-password"
        />
      </label>
      <label className="grid gap-1.5">
        <span>{t("Confirm Password")}</span>
        <Input
          name="confirm"
          type="password"
          value={confirm}
          onChange={(e) => setConfirm(e.target.value)}
          required
          minLength={12}
          placeholder={t("At Least 12 Characters")}
          autoComplete="new-password"
        />
      </label>
      <div className="flex flex-wrap justify-end gap-2 pt-2">
        <Button
          type="button"
          variant="outline"
          disabled={pending}
          onClick={close}
        >
          {t("Cancel")}
        </Button>
        <Button type="submit" disabled={pending}>
          {pending && <LoaderCircle className="animate-spin" />}
          {t("Reset Password")}
        </Button>
      </div>
    </form>
  );
}

function ApiKeysDrawer({
  actor,
  target,
  onChanged,
  close,
}: {
  actor: User;
  target: AccessUser;
  onChanged: () => Promise<void>;
  close: () => void;
}) {
  const queryClient = useQueryClient();
  const canManage = can(actor, "users", "write") && target.can_manage;
  const [creating, setCreating] = useState(false);
  const [issuedKey, setIssuedKey] = useState<string | null>(null);
  const [revoking, setRevoking] = useState<AdminApiKey | null>(null);
  const [keyName, setKeyName] = useState("");
  const [neverExpires, setNeverExpires] = useState(true);
  const [expiresAt, setExpiresAt] = useState(() => {
    const d = new Date(Date.now() + 90 * 86400 * 1000);
    return d.toISOString().slice(0, 10);
  });
  const [ipText, setIpText] = useState("");
  const [pending, setPending] = useState(false);

  const actorScopeItems: PermissionMeta[] = useMemo(() => {
    return actor.permissions
      .filter((p) => p.includes(":") && p !== "*:*")
      .map((id) => {
        const [resource, action] = id.split(":");
        return { id, resource, action };
      });
  }, [actor.permissions]);

  const groupedScopes = useMemo(
    () => groupPermissions(actorScopeItems),
    [actorScopeItems],
  );
  const [selectedScopes, setSelectedScopes] = useState<string[]>(() =>
    actorScopeItems.map((item) => item.id),
  );

  const keysQuery = useQuery({
    queryKey: ["access", "user-keys", target.name],
    queryFn: () =>
      api<{ keys: AdminApiKey[] }>("user-keys-list", { name: target.name }),
  });

  function toggleScope(id: string) {
    setSelectedScopes((prev) =>
      prev.includes(id) ? prev.filter((item) => item !== id) : [...prev, id],
    );
  }

  function toggleGroup(items: PermissionMeta[]) {
    const ids = items.map((item) => item.id);
    const allSelected = ids.every((id) => selectedScopes.includes(id));
    setSelectedScopes((prev) =>
      allSelected
        ? prev.filter((id) => !ids.includes(id))
        : Array.from(new Set([...prev, ...ids])),
    );
  }

  async function createKey(e: React.FormEvent) {
    e.preventDefault();
    if (selectedScopes.length === 0) {
      report(new Error("INVALID_SCOPE"));
      return;
    }
    const allowlist = ipText
      .split(/[\s,]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    setPending(true);
    try {
      const res = await api<{ api_key: string }>("user-key-create", {
        user_name: target.name,
        name: keyName.trim(),
        scopes: selectedScopes,
        never_expires: neverExpires,
        expires_at: neverExpires
          ? null
          : new Date(`${expiresAt}T23:59:59Z`).toISOString(),
        ip_allowlist: allowlist.length > 0 ? allowlist : null,
      });
      setIssuedKey(res.api_key);
      setCreating(false);
      setKeyName("");
      setIpText("");
      await Promise.all([
        queryClient.invalidateQueries({
          queryKey: ["access", "user-keys", target.name],
        }),
        onChanged(),
      ]);
    } catch (err) {
      report(err);
    } finally {
      setPending(false);
    }
  }

  const now = keysQuery.dataUpdatedAt;
  const keys = keysQuery.data?.keys ?? [];

  return (
    <>
      <Drawer
        title={t("API Keys")}
        subtitle={target.name}
        badge={
          <Badge status={target.api_key_enabled ? "active" : "disabled"} />
        }
        close={close}
        footer={
          canManage ? (
            <div className="flex w-full flex-wrap items-center justify-between gap-2">
              {!target.api_key_enabled && (
                <small className="text-muted-foreground">
                  {t("Enable API key access in Edit before issuing a key.")}
                </small>
              )}
              <Button
                className="ms-auto"
                disabled={!target.api_key_enabled || !target.enabled}
                onClick={() => {
                  setSelectedScopes(actorScopeItems.map((i) => i.id));
                  setCreating(true);
                }}
              >
                <Plus />
                {t("Create API Key")}
              </Button>
            </div>
          ) : undefined
        }
      >
        {keysQuery.isPending ? (
          <LoadingRows />
        ) : keysQuery.error ? (
          <ErrorState
            error={keysQuery.error}
            retry={() => void keysQuery.refetch()}
          />
        ) : keys.length === 0 ? (
          <div className="empty">
            <KeyRound />
            {t("No API keys yet.")}
          </div>
        ) : (
          <div className="grid gap-3">
            {keys.map((item) => {
              const expired =
                !item.revoked &&
                !!item.expires_at &&
                Date.parse(item.expires_at) <= now;
              const status = item.revoked
                ? "revoked"
                : expired
                  ? "expired"
                  : "active";
              return (
                <div key={item.id} className="panel grid gap-2">
                  <div className="pair">
                    <div className="grid gap-0.5">
                      <b>{item.name || item.id}</b>
                      <code className="text-xs text-muted-foreground">
                        {item.id}
                      </code>
                    </div>
                    <div className="flex items-center gap-2">
                      <Badge status={status} />
                      {canManage && !item.revoked && (
                        <Button
                          variant="outline"
                          size="sm"
                          onClick={() => setRevoking(item)}
                        >
                          {t("Revoke")}
                        </Button>
                      )}
                    </div>
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {item.scopes.map((scope) => (
                      <span key={scope} className="badge">
                        {scope}
                      </span>
                    ))}
                  </div>
                  <div className="grid gap-1 text-xs text-muted-foreground tabular-nums">
                    <span>
                      {t("Created")}: {date(item.created_at)}
                    </span>
                    <span>
                      {t("Expires")}:{" "}
                      {item.expires_at
                        ? date(item.expires_at)
                        : t("Never Expires")}
                    </span>
                    {item.last_used_at && (
                      <span>
                        {t("Last Used")}: {date(item.last_used_at)}
                      </span>
                    )}
                    {item.ip_allowlist && item.ip_allowlist.length > 0 && (
                      <span>
                        {t("IP Allowlist")}: {item.ip_allowlist.join(", ")}
                      </span>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </Drawer>

      {creating && (
        <Modal
          title="Create API Key"
          wide
          busy={pending}
          close={() => setCreating(false)}
        >
          <form className="grid gap-4" onSubmit={createKey}>
            <label className="grid gap-1.5">
              <span>{t("Key Name")}</span>
              <Input
                value={keyName}
                onChange={(e) => setKeyName(e.target.value)}
                maxLength={64}
                placeholder={t("Example: CI Deployment")}
              />
            </label>
            <label className="pair">
              <span>{t("Never Expires")}</span>
              <Switch
                checked={neverExpires}
                onCheckedChange={setNeverExpires}
              />
            </label>
            {!neverExpires && (
              <label className="grid gap-1.5">
                <span>{t("Expiration Date")}</span>
                <Input
                  type="date"
                  value={expiresAt}
                  onChange={(e) => setExpiresAt(e.target.value)}
                  required
                />
              </label>
            )}
            <label className="grid gap-1.5">
              <span>{t("IP Allowlist")}</span>
              <Input
                value={ipText}
                onChange={(e) => setIpText(e.target.value)}
                placeholder="10.0.0.0/8, 203.0.113.5"
                spellCheck={false}
              />
              <small className="text-muted-foreground">
                {t("Optional comma-separated IP addresses or CIDRs.")}
              </small>
            </label>
            <div className="grid gap-2">
              <div className="pair">
                <span className="text-[13px] font-medium text-foreground">
                  {t("Scopes")}
                </span>
                <div className="flex gap-2">
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    onClick={() =>
                      setSelectedScopes(actorScopeItems.map((i) => i.id))
                    }
                  >
                    {t("Select All")}
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    onClick={() => setSelectedScopes([])}
                  >
                    {t("Clear")}
                  </Button>
                </div>
              </div>
              <div className="perm-matrix">
                {groupedScopes.map((group) => {
                  const allIn = group.items.every((i) =>
                    selectedScopes.includes(i.id),
                  );
                  return (
                    <div key={group.resource} className="perm-group">
                      <label className="perm-group-head">
                        <input
                          type="checkbox"
                          checked={allIn}
                          onChange={() => toggleGroup(group.items)}
                        />
                        <span>{t(group.label)}</span>
                      </label>
                      <div className="perm-actions">
                        {group.items.map((item) => (
                          <label key={item.id} className="perm-action">
                            <input
                              type="checkbox"
                              checked={selectedScopes.includes(item.id)}
                              onChange={() => toggleScope(item.id)}
                            />
                            <span>
                              {t(ACTION_LABELS[item.action] ?? item.action)}
                            </span>
                          </label>
                        ))}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
            <div className="flex flex-wrap justify-end gap-2 pt-2">
              <Button
                type="button"
                variant="outline"
                disabled={pending}
                onClick={() => setCreating(false)}
              >
                {t("Cancel")}
              </Button>
              <Button type="submit" disabled={pending}>
                {pending && <LoaderCircle className="animate-spin" />}
                {t("Create")}
              </Button>
            </div>
          </form>
        </Modal>
      )}

      {issuedKey && (
        <Modal title="API Key Created" close={() => setIssuedKey(null)}>
          <p className="text-sm text-muted-foreground">
            {t("Copy this API key now. It will not be shown again.")}
          </p>
          <div className="address">
            <code>{issuedKey}</code>
            <Copy text={issuedKey} />
          </div>
          <div className="flex justify-end pt-2">
            <Button onClick={() => setIssuedKey(null)}>{t("Done")}</Button>
          </div>
        </Modal>
      )}

      {revoking && (
        <Modal title="Revoke API Key" close={() => setRevoking(null)}>
          <Confirm
            destructive
            label="Revoke"
            action={async () => {
              await api("user-key-revoke", { id: revoking.id });
              toast.success(t("Revoked"));
              setRevoking(null);
              await Promise.all([
                queryClient.invalidateQueries({
                  queryKey: ["access", "user-keys", target.name],
                }),
                onChanged(),
              ]);
            }}
            close={() => setRevoking(null)}
          >
            <b>{revoking.name || revoking.id}</b>
            <p>
              {t(
                "Requests using this key will fail immediately. This cannot be undone.",
              )}
            </p>
          </Confirm>
        </Modal>
      )}
    </>
  );
}

export function Users({
  user,
  applications,
}: {
  user: User;
  applications: Application[];
}) {
  const queryClient = useQueryClient();
  const canWrite = can(user, "users", "write");
  const [search, setSearch] = useState("");
  const [modal, setModal] = useState<ModalState>(null);
  const [keysTarget, setKeysTarget] = useState<AccessUser | null>(null);

  const usersQuery = useQuery({
    queryKey: ["access", "users"],
    queryFn: () => api<{ users: AccessUser[] }>("users-list"),
  });

  const rolesQuery = useQuery({
    queryKey: ["access", "assignable-roles"],
    enabled: canWrite,
    queryFn: () => api<{ roles: RoleSummary[] }>("users-roles"),
  });

  const appNames = useMemo(
    () => new Map(applications.map((a) => [a.id, a.name])),
    [applications],
  );

  const refreshAll = async () => {
    await Promise.all([
      usersQuery.refetch(),
      queryClient.invalidateQueries({ queryKey: ["session"] }),
    ]);
  };

  if (usersQuery.isPending) return <LoadingRows />;
  if (usersQuery.error) {
    return (
      <ErrorState
        error={usersQuery.error}
        retry={() => void usersQuery.refetch()}
      />
    );
  }

  const allUsers = usersQuery.data?.users ?? [];
  const term = search.trim().toLowerCase();
  const rows = term
    ? allUsers.filter(
        (u) =>
          u.name.toLowerCase().includes(term) ||
          u.role_display_name.toLowerCase().includes(term) ||
          (u.parent_name ?? "").toLowerCase().includes(term),
      )
    : allUsers;

  const assignableRoles = rolesQuery.data?.roles ?? [];

  const activeKeysTarget = keysTarget
    ? (allUsers.find((u) => u.name === keysTarget.name) ?? keysTarget)
    : null;

  return (
    <>
      <div className="toolbar">
        <Input
          type="search"
          aria-label={t("Search Users")}
          placeholder={t("Username or Role")}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
        {term && (
          <Button variant="outline" onClick={() => setSearch("")}>
            {t("Clear")}
          </Button>
        )}
        {canWrite && (
          <div className="actions ms-auto">
            <Button
              variant="outline"
              onClick={() => setModal({ kind: "invite" })}
            >
              <UserPlus />
              {t("Invite")}
            </Button>
            <Button onClick={() => setModal({ kind: "create" })}>
              <Plus />
              {t("Create User")}
            </Button>
          </div>
        )}
      </div>

      <Table
        label="Users"
        headers={[
          "Username",
          "Role",
          "Applications",
          "Status",
          "Authentication",
          "",
        ]}
        empty={rows.length === 0}
        emptyText={term ? "No Matches" : "No users found."}
        stacked
      >
        {rows.map((row) => {
          const appsSummary = row.all_applications
            ? t("All Applications")
            : row.application_ids
                .map((id) => appNames.get(id) ?? id)
                .join(", ");
          const menuItems = [
            {
              label: t("API Keys"),
              action: () => setKeysTarget(row),
            },
            ...(canWrite && row.can_manage
              ? [
                  {
                    label: t("Edit"),
                    action: () => setModal({ kind: "edit", target: row }),
                  },
                  {
                    label: t("Add Subuser"),
                    action: () =>
                      setModal({ kind: "create", parentName: row.name }),
                  },
                  {
                    label: t("Reset Password"),
                    action: () =>
                      setModal({ kind: "reset-password", target: row }),
                  },
                  ...(row.totp_enabled || row.passkey_count > 0
                    ? [
                        {
                          label: t("Reset 2FA"),
                          action: () =>
                            setModal({ kind: "reset-mfa", target: row }),
                        },
                      ]
                    : []),
                ]
              : []),
          ];

          return (
            <tr key={row.name}>
              <td>
                <div className="grid gap-0.5">
                  <span className="font-medium">{row.name}</span>
                  {row.parent_name && (
                    <small className="text-muted-foreground">
                      {t("Subuser of {parent}", { parent: row.parent_name })}
                    </small>
                  )}
                </div>
              </td>
              <td data-label={t("Role")}>
                {formatRoleName(row.role, row.role_display_name, t)}
              </td>
              <td data-label={t("Applications")}>
                {row.all_applications ? (
                  <span className="badge" data-status="open">
                    {t("All Applications")}
                  </span>
                ) : (
                  <span className="text-sm">{appsSummary || "—"}</span>
                )}
              </td>
              <td data-label={t("Status")}>
                <Badge status={row.enabled ? "active" : "disabled"} />
              </td>
              <td data-label={t("Authentication")}>
                <div className="flex flex-wrap gap-1.5">
                  {row.password_enabled && (
                    <span className="badge">{t("Password")}</span>
                  )}
                  {row.api_key_enabled && (
                    <span className="badge" data-status="open">
                      {row.active_key_count > 0
                        ? t("API Keys ({count})", {
                            count: row.active_key_count,
                          })
                        : t("API Key")}
                    </span>
                  )}
                  {row.totp_enabled && (
                    <span className="badge" data-status="active">
                      TOTP
                    </span>
                  )}
                  {row.passkey_count > 0 && (
                    <span className="badge" data-status="active">
                      {t("{count} Passkeys", { count: row.passkey_count })}
                    </span>
                  )}
                </div>
              </td>
              <td>
                <RowMenu items={menuItems} />
              </td>
            </tr>
          );
        })}
      </Table>

      {modal?.kind === "create" && (
        <Modal
          title={modal.parentName ? "Add Subuser" : "Create User"}
          close={() => setModal(null)}
        >
          <CreateUserForm
            actor={user}
            applications={applications}
            roles={assignableRoles}
            parentName={modal.parentName}
            onDone={refreshAll}
            close={() => setModal(null)}
          />
        </Modal>
      )}

      {modal?.kind === "invite" && (
        <Modal title="Invite User" close={() => setModal(null)}>
          <InviteUserForm
            actor={user}
            applications={applications}
            roles={assignableRoles}
            onCreated={(url, name) =>
              setModal({ kind: "invite-link", url, name })
            }
            close={() => setModal(null)}
          />
        </Modal>
      )}

      {modal?.kind === "invite-link" && (
        <Modal title="Invite Link" close={() => setModal(null)}>
          <p className="text-sm text-muted-foreground">
            {t("Anyone with this link can join. It expires in 24 hours.")}
          </p>
          <div className="address">
            <code>{modal.url}</code>
            <Copy text={modal.url} />
          </div>
          <div className="flex justify-end pt-2">
            <Button onClick={() => setModal(null)}>{t("Done")}</Button>
          </div>
        </Modal>
      )}

      {modal?.kind === "edit" && (
        <Modal title="Edit User" close={() => setModal(null)}>
          <EditUserForm
            actor={user}
            target={modal.target}
            applications={applications}
            roles={assignableRoles}
            onDone={refreshAll}
            close={() => setModal(null)}
          />
        </Modal>
      )}

      {modal?.kind === "reset-password" && (
        <Modal title="Reset Password" close={() => setModal(null)}>
          <ResetPasswordForm
            target={modal.target}
            onDone={refreshAll}
            close={() => setModal(null)}
          />
        </Modal>
      )}

      {modal?.kind === "reset-mfa" && (
        <Modal title="Reset 2FA" close={() => setModal(null)}>
          <Confirm
            destructive
            label="Reset 2FA"
            action={async () => {
              await api("user-reset-mfa", { name: modal.target.name });
              toast.success(t("Two-factor authentication reset."));
              setModal(null);
              await refreshAll();
            }}
            close={() => setModal(null)}
          >
            <div className="flex items-center gap-2 font-medium">
              <ShieldAlert size={16} />
              <span>{modal.target.name}</span>
            </div>
            <p>
              {t(
                "Removes their authenticator app and passkeys and signs out all active sessions.",
              )}
            </p>
          </Confirm>
        </Modal>
      )}

      {activeKeysTarget && (
        <ApiKeysDrawer
          actor={user}
          target={activeKeysTarget}
          onChanged={refreshAll}
          close={() => setKeysTarget(null)}
        />
      )}
    </>
  );
}
