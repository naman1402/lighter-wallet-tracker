import assert from "node:assert/strict";
import { test } from "node:test";
import { liveChange, pnlChange, pnlSeries, ticks, type Live } from "../lib/pnl.ts";
import type { PnlPoint, WalletPnl } from "../lib/types.ts";

const point = (timestamp: number, trade_pnl: string, trade_spot_pnl = "0", volume = "1"): PnlPoint => ({
  timestamp,
  trade_pnl,
  trade_spot_pnl,
  volume,
});

/** Account 2 starts late with a large cumulative PnL from before its first point. */
const pnl: WalletPnl = {
  accounts: {
    1: [point(0, "100", "1"), point(10, "110", "1"), point(20, "90", "4")],
    2: [point(10, "5000", "0", "100"), point(20, "5000.5")],
  },
  chart: [point(0, "100", "1"), point(10, "5110", "1", "101"), point(20, "5090.5", "4", "2")],
  change: { perp: "-9.5", spot: "3", volume: "3" },
  complete: false,
};

test("an account starting late adds no jump, and the series ends on the reported change", () => {
  const series = pnlSeries(pnl, null);
  assert.deepEqual(series.map((p) => p.perp), ["0", "10", "-9.5"]);
  assert.deepEqual(series.map((p) => p.volume), ["0", "1", "2"]);
  assert.equal(series.at(-1)!.total, "-6.5");
});

test("one account is measured from its own first point", () => {
  assert.deepEqual(pnlSeries(pnl, 2).map((p) => p.total), ["0", "0.5"]);
  assert.deepEqual(pnlChange(pnl, 1), { perp: "-10", spot: "3", volume: "2" });
});

test("fewer than two points are unknown, not zero", () => {
  assert.equal(pnlChange({ ...pnl, accounts: { 1: [point(0, "1")] } }, 1), null);
  assert.equal(pnlChange(pnl, 3), null);
});

test("ticks are round and stay inside the range", () => {
  assert.deepEqual(ticks(-12, 31, 5), [-10, 0, 10, 20, 30]);
});

/** Every account's value last moved at 9 seconds. */
const live = (equity: [number, string][], volume: [number, string][] = [], spot: [number, string][] = []): Live =>
  ({ equity: new Map(equity), changed: new Map(equity.map(([id]) => [id, 9_000])), resyncs: 1, volume: new Map(volume), spot: new Map(spot) });

test("the live change is counted from the load, for the chosen account", () => {
  const base = live([[1, "100"], [2, "50"]], [[1, "5"]]);
  const now = live([[1, "90.5"], [2, "57"]], [[1, "8"], [2, "4"]]);
  assert.deepEqual(liveChange(base, 10_000, now, null), { perp: "-2.5", spot: "0", volume: "7" });
  assert.deepEqual(liveChange(base, 10_000, now, 1), { perp: "-9.5", spot: "0", volume: "3" });
});

test("a value already old at the load is no base, but volume still counts", () => {
  const now = live([[1, "150"]], [[1, "9"]]);
  assert.deepEqual(liveChange(live([[1, "100"]]), 14_000, now, null), { perp: "0", spot: "0", volume: "9" });
});

test("a stream gap since the load stops the estimate", () => {
  const now = { ...live([[1, "150"]]), resyncs: 2 };
  assert.equal(liveChange(live([[1, "100"]]), 10_000, now, null).perp, "0");
});

test("a spot fill since the load stops that account's estimate", () => {
  const now = live([[1, "150"], [2, "40"]], [[2, "9"]], [[2, "9"]]);
  assert.deepEqual(liveChange(live([[1, "100"], [2, "50"]]), 10_000, now, null), { perp: "50", spot: "0", volume: "9" });
});
