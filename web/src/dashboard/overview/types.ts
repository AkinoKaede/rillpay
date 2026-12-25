import type { NetworkStatus } from "../network-status";

export type Stats = {
  orders: number;
  paid: number;
  active: number;
  missing: number;
  seconds: number | null;
  volume: string;
};
export type Summary = {
  current: Stats;
  previous: Stats;
  review: number;
  accumulating: number;
  pending: {
    usd: string;
    missing: number;
    addresses: number;
    priced_at: string | null;
  };
  series: {
    bucket: string;
    volume: string;
    orders: number;
    paid: number;
    groups: Record<string, string> | null;
  }[];
  distribution: {
    label: string;
    amount: string | null;
    transfers: number;
    usd: string | null;
  }[];
  recent: {
    id: string;
    reference: string;
    fiat: string;
    amount: string;
    created: string;
    status: string;
  }[];
  networks: NetworkStatus[];
};
