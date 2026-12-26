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

// Solid 1px hairline gridlines and muted axis inks for both light & dark modes.
const axes = (whole = false) => (
  <>
    <CartesianGrid vertical={false} stroke="var(--hairline)" strokeWidth={1} />
    <XAxis
      dataKey="tick"
      tickLine={false}
      axisLine={false}
      minTickGap={20}
      fontSize={11}
      tick={{ fill: "var(--color-muted-foreground)" }}
    />
    <YAxis
      allowDecimals={!whole}
      axisLine={false}
      tickLine={false}
      width={49}
      fontSize={11}
      tick={{ fill: "var(--color-muted-foreground)" }}
      tickFormatter={(v) =>
        Number(v).toLocaleString(locale, { notation: "compact" })
      }
    />
  </>
);

const tooltipStyle = {
  background: "var(--color-popover)",
  color: "var(--color-popover-foreground)",
  border: "1px solid var(--color-border)",
  borderRadius: 10,
  fontSize: 12,
  boxShadow: "var(--shadow-popover)",
};

export function ReceiptsChart({ series }: { series: Point[] }) {
  return (
    <ResponsiveContainer width="100%" height={250}>
      <AreaChart data={series}>
        <defs>
          <linearGradient id="inflow" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" stopColor="var(--viz-1)" stopOpacity={0.2} />
            <stop offset="1" stopColor="var(--viz-1)" stopOpacity={0.01} />
          </linearGradient>
        </defs>
        {axes()}
        <Tooltip
          contentStyle={tooltipStyle}
          itemStyle={{ color: "var(--color-popover-foreground)" }}
          labelStyle={{
            color: "var(--color-muted-foreground)",
            fontWeight: 500,
          }}
          formatter={(v) => money(String(v))}
        />
        <Area
          type="monotone"
          dataKey="amount"
          name={t("Received")}
          stroke="var(--viz-1)"
          strokeWidth={2}
          fill="url(#inflow)"
          isAnimationActive={false}
        />
      </AreaChart>
    </ResponsiveContainer>
  );
}

export function ReceiptsTable({ series }: { series: Point[] }) {
  return (
    <div className="chart-data-table">
      <table>
        <thead>
          <tr>
            <th>{t("Period")}</th>
            <th className="text-end">{t("Received")}</th>
          </tr>
        </thead>
        <tbody>
          {series.map((point) => (
            <tr key={point.tick}>
              <td className="tabular-nums">{point.tick}</td>
              <td className="text-end tabular-nums">
                {money(String(point.amount))}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function OrdersChart({ series }: { series: Point[] }) {
  return (
    <ResponsiveContainer width="100%" height={150}>
      <BarChart data={series} barGap={2}>
        {axes(true)}
        <Tooltip
          contentStyle={tooltipStyle}
          itemStyle={{ color: "var(--color-popover-foreground)" }}
          labelStyle={{
            color: "var(--color-muted-foreground)",
            fontWeight: 500,
          }}
          cursor={{ fill: "var(--surface-hover)" }}
          formatter={(v) => Number(v).toLocaleString(locale)}
        />
        <Bar
          dataKey="orders"
          name={t("Orders")}
          fill="var(--color-chart-muted)"
          radius={[4, 4, 0, 0]}
          isAnimationActive={false}
          maxBarSize={18}
        />
        <Bar
          dataKey="paid"
          name={t("Paid")}
          fill="var(--viz-1)"
          radius={[4, 4, 0, 0]}
          isAnimationActive={false}
          maxBarSize={18}
        />
      </BarChart>
    </ResponsiveContainer>
  );
}

export function OrdersTable({ series }: { series: Point[] }) {
  return (
    <div className="chart-data-table">
      <table>
        <thead>
          <tr>
            <th>{t("Period")}</th>
            <th className="text-end">{t("Orders")}</th>
            <th className="text-end">{t("Paid")}</th>
          </tr>
        </thead>
        <tbody>
          {series.map((point) => (
            <tr key={point.tick}>
              <td className="tabular-nums">{point.tick}</td>
              <td className="text-end tabular-nums">
                {point.orders.toLocaleString(locale)}
              </td>
              <td className="text-end tabular-nums">
                {point.paid.toLocaleString(locale)}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
