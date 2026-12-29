import type { PermissionMeta, User } from "./types";

export function can(
  user: Pick<User, "permissions"> | undefined | null,
  resource: string,
  action = "read",
): boolean {
  if (!user?.permissions?.length) return false;
  return user.permissions.some(
    (p) =>
      p === "*" ||
      p === "*:*" ||
      p === `${resource}:*` ||
      p === `${resource}:${action}`,
  );
}

export function canReadPage(user: User, page: string): boolean {
  switch (page) {
    case "Dashboard":
      return can(user, "dashboard", "read");
    case "Orders":
      return can(user, "orders", "read");
    case "Deposits":
    case "Deposit Addresses":
      return can(user, "deposits", "read");
    case "Payments":
      return can(user, "payments", "read");
    case "Sweeps":
      return can(user, "sweeps", "read") || can(user, "sweeps", "settings");
    case "Networks":
      return can(user, "networks", "read");
    case "Exchange Rates":
      return can(user, "rates", "read");
    case "Users":
      return can(user, "users", "read");
    case "Roles":
      return can(user, "roles", "read");
    case "Audit Events":
      return can(user, "audit-events", "read");
    case "Settings":
      return can(user, "applications", "read");
    case "Security":
      return true;
    default:
      return false;
  }
}

const PAGE_ORDER = [
  "Dashboard",
  "Orders",
  "Deposits",
  "Deposit Addresses",
  "Payments",
  "Sweeps",
  "Networks",
  "Exchange Rates",
  "Users",
  "Roles",
  "Audit Events",
  "Settings",
  "Security",
];

export function firstPermittedPage(user: User): string {
  return PAGE_ORDER.find((p) => canReadPage(user, p)) ?? "Security";
}

export const RESOURCE_LABELS: Record<string, string> = {
  dashboard: "Dashboard",
  orders: "Orders",
  deposits: "Deposits",
  payments: "Payments",
  sweeps: "Sweeps",
  rates: "Exchange Rates",
  networks: "Networks",
  assets: "Assets",
  webhooks: "Webhooks",
  applications: "Applications",
  users: "Users",
  roles: "Roles",
  "audit-events": "Audit Events",
};

export const ACTION_LABELS: Record<string, string> = {
  read: "Read",
  write: "Write",
  review: "Review",
  settings: "Settings",
};

export function groupPermissions(
  catalog: PermissionMeta[],
): { resource: string; label: string; items: PermissionMeta[] }[] {
  const map = new Map<string, PermissionMeta[]>();
  for (const item of catalog) {
    const existing = map.get(item.resource);
    if (existing) existing.push(item);
    else map.set(item.resource, [item]);
  }
  return Array.from(map.entries()).map(([resource, items]) => ({
    resource,
    label: RESOURCE_LABELS[resource] ?? resource,
    items,
  }));
}

export function formatRoleName(
  role: string,
  displayName: string,
  translate: (key: string) => string,
): string {
  if (role === "owner" || role === "operator" || role === "viewer") {
    return translate(role[0].toUpperCase() + role.slice(1));
  }
  return displayName || role;
}
