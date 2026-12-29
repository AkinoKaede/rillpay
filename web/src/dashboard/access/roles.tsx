import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { LoaderCircle, Plus } from "lucide-react";
import { toast } from "sonner";
import { ErrorState } from "@/components/error-state";
import { LoadingRows } from "@/components/loading";
import { RowMenu } from "@/components/menu";
import { Confirm, Modal } from "@/components/modal";
import { Badge, Table } from "@/components/table";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { t } from "@/i18n";
import { api } from "@/lib/api";
import { report } from "@/lib/errors";
import {
  ACTION_LABELS,
  RESOURCE_LABELS,
  can,
  formatRoleName,
  groupPermissions,
} from "@/lib/permissions";
import type { PermissionMeta, RoleSummary, User } from "@/lib/types";

type RolesResponse = {
  roles: RoleSummary[];
  catalog: PermissionMeta[];
  all_permissions: PermissionMeta[];
};

type RoleModal =
  | { kind: "view"; role: RoleSummary }
  | { kind: "edit"; role?: RoleSummary }
  | { kind: "archive"; role: RoleSummary; archived: boolean }
  | null;

function RoleEditor({
  role,
  catalog,
  onSaved,
  close,
}: {
  role?: RoleSummary;
  catalog: PermissionMeta[];
  onSaved: () => Promise<void>;
  close: () => void;
}) {
  const [displayName, setDisplayName] = useState(role?.display_name ?? "");
  const [selected, setSelected] = useState<string[]>(role?.permissions ?? []);
  const [pending, setPending] = useState(false);

  const grouped = useMemo(() => groupPermissions(catalog), [catalog]);

  function togglePerm(id: string) {
    setSelected((prev) =>
      prev.includes(id) ? prev.filter((item) => item !== id) : [...prev, id],
    );
  }

  function toggleGroup(items: PermissionMeta[]) {
    const ids = items.map((i) => i.id);
    const allIn = ids.every((id) => selected.includes(id));
    setSelected((prev) =>
      allIn
        ? prev.filter((id) => !ids.includes(id))
        : Array.from(new Set([...prev, ...ids])),
    );
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    const trimmed = displayName.trim();
    if (!trimmed) {
      report(new Error("INVALID_ROLE_NAME"));
      return;
    }
    setPending(true);
    try {
      await api("role-save", {
        id: role?.id,
        display_name: trimmed,
        permissions: selected,
      });
      toast.success(t("Saved"));
      await onSaved();
      close();
    } catch (err) {
      report(err);
    } finally {
      setPending(false);
    }
  }

  return (
    <form className="grid gap-4" onSubmit={submit}>
      <label className="grid gap-1.5">
        <span>{t("Role Name")}</span>
        <Input
          value={displayName}
          onChange={(e) => setDisplayName(e.target.value)}
          required
          maxLength={100}
          placeholder={t("Example: Finance Reviewer")}
        />
      </label>
      <div className="grid gap-2">
        <div className="pair">
          <span className="text-[13px] font-medium text-foreground">
            {t("Permissions")}
          </span>
          <div className="flex gap-2">
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => setSelected(catalog.map((p) => p.id))}
            >
              {t("Select All")}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => setSelected([])}
            >
              {t("Clear")}
            </Button>
          </div>
        </div>
        <div className="perm-matrix">
          {grouped.map((group) => {
            const allIn = group.items.every((item) =>
              selected.includes(item.id),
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
                        checked={selected.includes(item.id)}
                        onChange={() => togglePerm(item.id)}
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

function RolePermissionsView({
  role,
  allPermissions,
}: {
  role: RoleSummary;
  allPermissions: PermissionMeta[];
}) {
  const permSet = useMemo(() => new Set(role.permissions), [role.permissions]);
  const grouped = useMemo(() => {
    const items = allPermissions.filter(
      (p) => permSet.has("*:*") || permSet.has(p.id),
    );
    return groupPermissions(items);
  }, [allPermissions, permSet]);

  if (grouped.length === 0) {
    return (
      <p className="text-sm text-muted-foreground">
        {t("No permissions assigned.")}
      </p>
    );
  }

  return (
    <div className="perm-matrix">
      {grouped.map((group) => (
        <div key={group.resource} className="perm-group">
          <div className="perm-group-head">
            <span>{t(RESOURCE_LABELS[group.resource] ?? group.label)}</span>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {group.items.map((item) => (
              <span key={item.id} className="badge" data-status="open">
                {t(ACTION_LABELS[item.action] ?? item.action)}
              </span>
            ))}
          </div>
        </div>
      ))}
    </div>
  );
}

export function Roles({ user }: { user: User }) {
  const queryClient = useQueryClient();
  const canWrite = can(user, "roles", "write");
  const [archived, setArchived] = useState(false);
  const [modal, setModal] = useState<RoleModal>(null);

  const query = useQuery({
    queryKey: ["access", "roles", archived],
    queryFn: () => api<RolesResponse>("roles-list", { archived }),
  });

  const refresh = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["access", "roles"] }),
      queryClient.invalidateQueries({
        queryKey: ["access", "assignable-roles"],
      }),
    ]);
  };

  if (query.isPending) return <LoadingRows />;
  if (query.error) {
    return (
      <ErrorState error={query.error} retry={() => void query.refetch()} />
    );
  }

  const roles = query.data?.roles ?? [];
  const catalog = query.data?.catalog ?? [];
  const allPermissions = query.data?.all_permissions ?? catalog;

  return (
    <>
      <div className="toolbar">
        <div className="view-toggle" role="group" aria-label={t("Status")}>
          <button
            type="button"
            aria-pressed={!archived}
            onClick={() => setArchived(false)}
          >
            {t("Active")}
          </button>
          <button
            type="button"
            aria-pressed={archived}
            onClick={() => setArchived(true)}
          >
            {t("Archived")}
          </button>
        </div>
        {canWrite && (
          <Button
            className="ms-auto"
            onClick={() => setModal({ kind: "edit" })}
          >
            <Plus />
            {t("Create Role")}
          </Button>
        )}
      </div>

      <Table
        label="Roles"
        headers={["Role", "Permissions", "Status", ""]}
        empty={roles.length === 0}
        emptyText={archived ? "No archived roles." : "No roles found."}
        stacked
      >
        {roles.map((role) => {
          const isFull =
            role.permissions.includes("*:*") || role.id === "owner";
          const items = [
            {
              label: t("View Permissions"),
              action: () => setModal({ kind: "view", role }),
            },
            ...(canWrite && !role.builtin
              ? [
                  ...(!role.archived
                    ? [
                        {
                          label: t("Edit"),
                          action: () => setModal({ kind: "edit", role }),
                        },
                      ]
                    : []),
                  {
                    label: t(role.archived ? "Restore" : "Archive"),
                    action: () =>
                      setModal({
                        kind: "archive",
                        role,
                        archived: !role.archived,
                      }),
                  },
                ]
              : []),
          ];

          return (
            <tr key={role.id}>
              <td>
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-medium">
                    {formatRoleName(role.id, role.display_name, t)}
                  </span>
                  {role.builtin && (
                    <span className="badge">{t("Built-in")}</span>
                  )}
                </div>
              </td>
              <td data-label={t("Permissions")}>
                {isFull ? (
                  <span className="badge" data-status="open">
                    {t("Full Access")}
                  </span>
                ) : (
                  <span className="tabular-nums">
                    {t("{count} permissions", {
                      count: role.permissions.length,
                    })}
                  </span>
                )}
              </td>
              <td data-label={t("Status")}>
                <Badge status={role.archived ? "archived" : "active"} />
              </td>
              <td>
                <RowMenu items={items} />
              </td>
            </tr>
          );
        })}
      </Table>

      {modal?.kind === "view" && (
        <Modal
          title={formatRoleName(modal.role.id, modal.role.display_name, t)}
          wide
          close={() => setModal(null)}
        >
          <RolePermissionsView
            role={modal.role}
            allPermissions={allPermissions}
          />
        </Modal>
      )}

      {modal?.kind === "edit" && (
        <Modal
          title={modal.role ? "Edit Role" : "Create Role"}
          wide
          close={() => setModal(null)}
        >
          <RoleEditor
            role={modal.role}
            catalog={catalog}
            onSaved={refresh}
            close={() => setModal(null)}
          />
        </Modal>
      )}

      {modal?.kind === "archive" && (
        <Modal
          title={modal.archived ? "Archive Role" : "Restore Role"}
          close={() => setModal(null)}
        >
          <Confirm
            destructive={modal.archived}
            label={modal.archived ? "Archive" : "Restore"}
            action={async () => {
              await api("role-archive", {
                id: modal.role.id,
                archived: modal.archived,
              });
              toast.success(
                t(modal.archived ? "Role archived." : "Role restored."),
              );
              setModal(null);
              await refresh();
            }}
            close={() => setModal(null)}
          >
            <b>{modal.role.display_name}</b>
            <p>
              {t(
                modal.archived
                  ? "Existing users keep their permissions, but this role can no longer be edited or assigned to new users."
                  : "This role becomes editable and assignable again.",
              )}
            </p>
          </Confirm>
        </Modal>
      )}
    </>
  );
}
