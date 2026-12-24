import assert from "node:assert/strict";
import { test } from "node:test";
import { pnlChange, pnlSeries, ticks } from "../lib/pnl.ts";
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
