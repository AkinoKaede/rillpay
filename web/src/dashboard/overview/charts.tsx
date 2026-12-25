import {
  Area,
  AreaChart,
  Bar,
  BarChart,
  CartesianGrid,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import { locale, money, t } from "@/i18n";

export type Point = {
  tick: string;
  amount: number;
  orders: number;
  paid: number;
};

// Orders are counted, so their axis has no halves.
const axes = (whole = false) => (
  <>
    <CartesianGrid
      vertical={false}
      stroke="var(--color-border)"
      strokeDasharray="3 4"
    />
    <XAxis
      dataKey="tick"
      tickLine={false}
      axisLine={false}
      minTickGap={20}
      fontSize={11}
    />
    <YAxis
      allowDecimals={!whole}
      axisLine={false}
      tickLine={false}
      width={49}
      fontSize={11}
      tickFormatter={(v) =>
        Number(v).toLocaleString(locale, { notation: "compact" })
      }
    />
  </>
);

export function ReceiptsChart({ series }: { series: Point[] }) {
  return (
    <ResponsiveContainer width="100%" height={250}>
      <AreaChart data={series}>
        <defs>
          <linearGradient id="inflow" x1="0" y1="0" x2="0" y2="1">
            <stop
              offset="0"
              stopColor="var(--color-chart)"
              stopOpacity={0.25}
            />
            <stop
              offset="1"
              stopColor="var(--color-chart)"
              stopOpacity={0.015}
            />
          </linearGradient>
        </defs>
        {axes()}
        <Tooltip formatter={(v) => money(String(v))} />
        <Area
          type="monotone"
          dataKey="amount"
          name={t("Received")}
          stroke="var(--color-chart)"
          strokeWidth={2}
          fill="url(#inflow)"
          isAnimationActive={false}
        />
      </AreaChart>
    </ResponsiveContainer>
  );
}

export function OrdersChart({ series }: { series: Point[] }) {
  return (
    <ResponsiveContainer width="100%" height={150}>
      <BarChart data={series}>
        {axes(true)}
        <Tooltip cursor={{ fill: "var(--color-secondary)" }} />
        <Bar
          dataKey="orders"
          name={t("Orders")}
          fill="var(--color-chart-muted)"
          radius={[4, 4, 0, 0]}
          isAnimationActive={false}
          maxBarSize={22}
        />
        <Bar
          dataKey="paid"
          name={t("Paid")}
          fill="var(--color-chart)"
          radius={[4, 4, 0, 0]}
          isAnimationActive={false}
          maxBarSize={22}
        />
      </BarChart>
    </ResponsiveContainer>
  );
}
