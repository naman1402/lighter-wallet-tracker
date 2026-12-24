import { sign, subtract, sum } from "./decimal.ts";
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

/** Lighter streams portfolio value with account events such as fills, not with prices. */
const CURRENT_MS = 5_000;

/**
 * Per account, what the stream holds: its portfolio value, when the stream last moved it, and
 * the USD volume of all live fills and of the spot ones since the page opened.
 */
export type Live = {
  equity: Map<number, string>;
  changed: Map<number, number>;
  /** Stream snapshots so far. Fills and transfers from a gap before one never arrive as events. */
  resyncs: number;
  volume: Map<number, string>;
  spot: Map<number, string>;
};

/**
 * What the stream has shown since `base` was taken with a PnL load at `at`. An estimate that the
 * next load corrects: Lighter's perp PnL follows portfolio value, which transfers move too.
 */
export function liveChange(base: Live, at: number, now: Live, account: number | null): PnlChange {
  const ids = [...now.equity.keys()].filter((id) => account === null || id === account);
  const since = (kind: "volume" | "spot", id: number) => subtract(now[kind].get(id) ?? "0", base[kind].get(id) ?? "0");
  return {
    // A value already old at the load is no base: the load has moves it lacks. A spot trade swaps
    // collateral for an asset without a price here, and a stream gap may hide one. In each case
    // the account waits for the next load.
    perp: sum(ids.flatMap((id) =>
      base.resyncs === now.resyncs && at - (base.changed.get(id) ?? 0) < CURRENT_MS && !sign(since("spot", id))
        ? subtract(now.equity.get(id)!, base.equity.get(id)!) : [])),
    spot: "0",
    volume: sum(ids.map((id) => since("volume", id))),
  };
}

export const addChange = (to: PnlChange, by: PnlChange): PnlChange => ({
  perp: sum([to.perp, by.perp]), spot: sum([to.spot, by.spot]), volume: sum([to.volume, by.volume]),
});

/** Round axis values inside `[min, max]`. */
export function ticks(min: number, max: number, count: number): number[] {
  const rough = (max - min) / count;
  const magnitude = 10 ** Math.floor(Math.log10(rough));
  const step = magnitude * ([1, 2, 2.5, 5].find((m) => m * magnitude >= rough) ?? 10);
  const values = [];
  for (let i = Math.ceil(min / step); i * step <= max; i++) values.push(i * step);
  return values;
}
