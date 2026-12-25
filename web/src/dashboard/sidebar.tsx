import {
  ArrowLeftRight,
  Building2,
  ChevronDown,
  Coins,
  CreditCard,
  Landmark,
  LayoutDashboard,
  LogOut,
  Network,
  QrCode,
  Receipt,
  Settings,
  ShieldCheck,
  Wallet,
  Webhook,
  type LucideIcon,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Logo } from "@/components/logo";
import { Menu } from "@/components/menu";
import { t } from "@/i18n";
import type { Dashboard, User } from "@/lib/types";

type Item = [page: string, icon: LucideIcon];
const groups: { title: string; owner?: boolean; items: Item[] }[] = [
  {
    title: "Collection",
    items: [
      ["Orders", Receipt],
      ["Deposits", Wallet],
      ["Deposit Addresses", QrCode],
      ["Payments", CreditCard],
    ],
  },
  {
    title: "Treasury",
    items: [
      ["Sweeps", Landmark],
      ["Assets", Coins],
      ["Exchange Rates", ArrowLeftRight],
    ],
  },
  {
    title: "Administration",
    owner: true,
    items: [
      ["Webhook Deliveries", Webhook],
      ["RPC", Network],
    ],
  },
];

type Props = {
  drawer: boolean;
  page: string;
  user: User;
  applicationId: string;
  data: Dashboard;
  select: (id: string) => void;
  go: (page: string) => void;
  show: (modal: string) => void;
  signOut: () => void;
};
export function Sidebar({
  drawer,
  page,
  user,
  applicationId,
  data,
  select,
  go,
  show,
  signOut,
}: Props) {
  const current = data.applications.find(
    (application) => application.id === applicationId,
  )!;
  const owner = user.role === "owner";
  const link = ([title, Icon]: Item) => (
    <button
      key={title}
      aria-current={page === title ? "page" : undefined}
      onClick={() => go(title)}
    >
      <Icon />
      {t(title)}
    </button>
  );
  return (
    <aside className={drawer ? "shown" : ""}>
      <Logo />
      <Menu
        trigger={
          <Button variant="outline" className="application-switcher">
            <Building2 />
            <span>{current.name}</span>
            <ChevronDown />
          </Button>
        }
        items={[
          ...data.applications.map((application) => ({
            label: application.enabled ? (
              application.name
            ) : (
              <>
                {application.name}
                <small>{t("Disabled")}</small>
              </>
            ),
            active: application.id === applicationId,
            action: () => select(application.id),
          })),
          ...(owner
            ? [
                {
                  label: t("Add Application"),
                  active: false,
                  action: () => show("Add Application"),
                },
              ]
            : []),
        ]}
      />
      <nav>
        <div className="nav-pages">
          {link(["Dashboard", LayoutDashboard])}
          {groups
            .filter((group) => owner || !group.owner)
            .map(({ title, items }) => (
              <div key={title} role="group" aria-label={t(title)}>
                <small aria-hidden="true">{t(title)}</small>
                {items.map(link)}
              </div>
            ))}
        </div>
        {/* Outside the scrolling list, so a short window cannot hide it. */}
        <div className="nav-pinned">{link(["Settings", Settings])}</div>
      </nav>
      <div className="profile">
        <i>{user.name[0].toUpperCase()}</i>
        <div title={user.name}>
          {user.name}
          <small>{t(user.role[0].toUpperCase() + user.role.slice(1))}</small>
        </div>
        <Button
          aria-label={t("Security")}
          title={t("Security")}
          aria-current={page === "Security" ? "page" : undefined}
          variant="ghost"
          size="icon"
          onClick={() => go("Security")}
        >
          <ShieldCheck />
        </Button>
        <Button
          aria-label={t("Sign Out")}
          title={t("Sign Out")}
          variant="ghost"
          size="icon"
          onClick={signOut}
        >
          <LogOut />
        </Button>
      </div>
    </aside>
  );
}
