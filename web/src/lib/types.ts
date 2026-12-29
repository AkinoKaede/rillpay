export type User = {
  name: string;
  role: string;
  role_display_name: string;
  parent_name: string | null;
  all_applications: boolean;
  application_ids: string[];
  permissions: string[];
  can_create_independent_users: boolean;
};

export type AccessUser = {
  name: string;
  role: string;
  role_display_name: string;
  parent_name: string | null;
  enabled: boolean;
  password_enabled: boolean;
  api_key_enabled: boolean;
  all_applications: boolean;
  application_ids: string[];
  totp_enabled: boolean;
  passkey_count: number;
  active_key_count: number;
  created_at: string;
  can_manage: boolean;
};

export type PermissionMeta = {
  id: string;
  resource: string;
  action: string;
};

export type RoleSummary = {
  id: string;
  display_name: string;
  builtin: boolean;
  archived?: boolean;
  permissions: string[];
};

export type AdminApiKey = {
  id: string;
  user_name: string;
  name: string;
  scopes: string[];
  ip_allowlist: string[] | null;
  expires_at: string | null;
  revoked: boolean;
  last_used_at: string | null;
  created_at: string;
};

export type AuditEvent = {
  id: number;
  actor: string;
  action: string;
  detail: Record<string, unknown>;
  created: string;
};
export type Asset = {
  id: string;
  chain: number;
  symbol: string;
  contract: string;
  decimals: number;
  enabled: boolean;
  connected: boolean;
  min_deposit: string;
};
export type Order = {
  id: string;
  token: string | null;
  name: string;
  reference: string;
  kind: "payment" | "deposit";
  fiat: string;
  amount: string;
  paid: string;
  remaining: string;
  credited: string;
  deposit_precision: number | null;
  status: string;
  mixed: boolean;
  tolerance: string;
  created: string;
  expires_at: string | null;
};
export type Quote = {
  id: string;
  asset: string;
  address: string;
  due: string;
  amount_to_send: string;
  other_pending: boolean;
  minimum: string;
  accumulated: string;
  excess: string;
  remaining: string;
  units: string;
  rate: string;
  source: string;
  expired: boolean;
  locked_until?: string;
};
export type PendingTransaction = {
  address: string;
  chain_id: number;
  tx: string;
  log_index: number;
  token: string;
  amount: string;
  confirmations: number;
  confirmation_mode: "confirmations" | "safe" | "finalized";
  required_confirmations: number | null;
};
/** A finished transfer, as the checkout and its history return it. */
export type Transaction = {
  address: string;
  accumulating: boolean;
  status: "confirmed" | "review";
  chain_id: number;
  tx: string;
  log_index: number;
  token: string | null;
  amount: string | null;
  value: string | null;
  credit_id: string | null;
  reason: string | null;
  confirmed_at: string;
};
export type Checkout = {
  /** Real networks. False while the gateway runs on local test chains. */
  live: boolean;
  pending_transactions: PendingTransaction[];
  recent_transactions: Transaction[];
  order: Order & {
    expired: boolean;
    redirect_url?: string;
    pending: string;
  };
  assets: Asset[];
  address_limit: number;
  next_address_at: string | null;
  slots: { slot: number; address: string }[];
  quote?: Quote;
};
export type Application = {
  id: string;
  name: string;
  enabled: boolean;
  deposit_currency: string;
  deposit_precision: number;
  deposit_convert: boolean;
  webhook: string | null;
  ip_allowlist: string[] | null;
  keyed: boolean;
};
export type ReviewPreview = {
  id: string;
  reference: string;
  kind: "payment" | "deposit";
  status: string;
  currency: string;
  due: string;
  paid: string;
  credited: string;
  reason: string;
  token: string | null;
  contract: string;
  blocked?: boolean;
  editable?: boolean;
  rate?: string;
  value?: string;
  after?: string;
  credit?: string | null;
  outcome?: string;
  accumulating?: boolean;
};
export type Pagination = {
  page: number;
  page_size: number;
  total: number;
  pages: number;
};
export type Dashboard = {
  applications: Application[];
  orders: Order[];
  /** Cursor of the next page of orders, or of payments when those are searched. */
  next: string | null;
  pagination?: Pagination;
  counts?: Record<string, number>;
  assets: (Asset & { preset: boolean })[];
  balances: {
    id: string;
    order_id: string;
    asset: string;
    address: string;
    balance: string;
    sweep_retry_at: string | null;
  }[];
  transfers: {
    chain: number;
    tx: string;
    idx: number;
    order_id: string;
    amount: string | null;
    status: string;
    asset: string | null;
    reason?: string;
    resolution?: {
      by: string;
      at: string;
      reason: string;
      preview?: ReviewPreview;
      order?: ReviewPreview;
    } | null;
    units?: string;
    contract?: string;
    address: string;
    observed: string;
  }[];
  config: {
    mode: "auto" | "fixed";
    ttl: number;
    sweep_currency: string;
    threshold: string | null;
    large_threshold: string | null;
    batch_trigger: number | null;
    max_wait_hours: number | null;
    fee_bps: number;
    auto_sweep: boolean;
  };
  rates: { coin: string; fiat: string; rate: string }[];
  market: {
    fiat: string;
    updated: string;
    stale: boolean;
    prices?: Record<string, string> | null;
  }[];
  chains: { chain: number; height: number }[];
  /** Networks this gateway is connected to. */
  networks: number[];
  /** Connected networks whose RPC is currently enabled. */
  active_networks: number[];
  network_settings: {
    chain: number;
    display_name: string | null;
  }[];
  network: { deployer: string; registry: string; factory: string };
};
