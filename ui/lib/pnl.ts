import { subtract, sum } from "./decimal.ts";
import type { PnlChange, WalletPnl } from "./types.ts";

export const RANGES = {
  "24H": { days: 1, resolution: "1h" },
  "7D": { days: 7, resolution: "1h" },
  "30D": { days: 30, resolution: "1d" },
  "90D": { days: 90, resolution: "1d" },
  "1Y": { days: 365, resolution: "1d" },
  All: { days: null, resolution: "1d" },
} as const;

export type Range = keyof typeof RANGES;

export type SeriesPoint = PnlChange & { timestamp: number; total: string };

/**
 * PnL since the start of the period for one account, or for the wallet when `account` is null.
 * Each account counts from its own first point, so one that starts late adds no jump and the
 * series ends on the change the tracker reports. The first volume predates the period.
 */
export function pnlSeries(pnl: WalletPnl, account: number | null): SeriesPoint[] {
  const own = account === null ? null : (pnl.accounts[account] ?? []);
  const points = own ?? pnl.chart;
  const firsts = (own ? [own] : Object.values(pnl.accounts))
    .flatMap((held) => held[0] ?? [])
    .sort((a, b) => a.timestamp - b.timestamp);
  let started = 0;
  let base = { perp: "0", spot: "0" };
  return points.map((point, i) => {
    let volume = point.volume;
    for (let first = firsts[started]; first && first.timestamp <= point.timestamp; first = firsts[++started]) {
      volume = subtract(volume, first.volume);
      base = { perp: sum([base.perp, first.trade_pnl]), spot: sum([base.spot, first.trade_spot_pnl]) };
    }
    const perp = subtract(point.trade_pnl, base.perp);
    const spot = subtract(point.trade_spot_pnl, base.spot);
    return { timestamp: point.timestamp, perp, spot, total: sum([perp, spot]), volume: i ? volume : "0" };
  });
}

/** Null when unknown, which is not zero. The volume before the first point is not part of it. */
export function pnlChange(pnl: WalletPnl, account: number | null): PnlChange | null {
  if (account === null) return pnl.change;
  const [first, ...rest] = pnl.accounts[account] ?? [];
  const last = rest.at(-1);
  if (!first || !last) return null;
  return {
    perp: subtract(last.trade_pnl, first.trade_pnl),
    spot: subtract(last.trade_spot_pnl, first.trade_spot_pnl),
    volume: sum(rest.map((p) => p.volume)),
  };
}

/** Round axis values inside `[min, max]`. */
export function ticks(min: number, max: number, count: number): number[] {
  const rough = (max - min) / count;
  const magnitude = 10 ** Math.floor(Math.log10(rough));
  const step = magnitude * ([1, 2, 2.5, 5].find((m) => m * magnitude >= rough) ?? 10);
  const values = [];
  for (let i = Math.ceil(min / step); i * step <= max; i++) values.push(i * step);
  return values;
}
