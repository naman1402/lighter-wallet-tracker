import assert from "node:assert/strict";
import { test } from "node:test";
import { addActivity, ago, changedPositions, liveFills, type Activity } from "../lib/activity.ts";
import type { Frame, StreamTrade } from "../lib/types.ts";
import { directionOf, fillKey } from "../lib/wallet.ts";

const trade: StreamTrade = {
  trade_id: 1, bid_account_id: 2, ask_account_id: 3, is_maker_ask: true,
  market_kind: "perps", market_id: 1, market_symbol: "BTC", type: "trade", timestamp: 1000,
  ask_id: "10", bid_id: "20", size: "0.12", price: "47174", usd_amount: "5660.88",
  taker_position_size_before: "-1", maker_position_size_before: "0.120",
};

const frame = (account: number, changes: Partial<StreamTrade> = {}): Frame => ({
  type: "account",
  data: { account, assets: null, positions: {}, funding_histories: {}, trades: { 1: [{ ...trade, ...changes }] } },
});
const fill = (changes: Partial<StreamTrade> = {}) => liveFills([frame(2, changes)], new Set())[0]!;

test("snapshots and stats never create fills or pulses", () => {
  const frames = [{ type: "snapshot" }, { type: "stats" }] as Frame[];
  assert.deepEqual(liveFills(frames, new Set()), []);
  assert.deepEqual(frames.flatMap((f) => changedPositions(null, f)), []);
});

test("a repeated trade keeps each tracked side exactly once across batches", () => {
  const seen = new Set<string>();
  const fills = liveFills([frame(2), frame(2), frame(3), frame(4)], seen);
  assert.deepEqual(fills.map(fillKey), ["1:2:buy", "1:3:sell"]);
  assert.deepEqual(fills.map(directionOf), ["Reduce Short", "Close Long"]);
  assert.deepEqual(liveFills([frame(3)], seen), []);
});

test("a maker bid uses the maker's prior position", () => {
  assert.equal(directionOf(fill({ is_maker_ask: false })), "Increase Long");
});

test("a flip by one decimal unit stays distinct from a close", () => {
  const before = "-0.1199999999999999999999999999";
  assert.equal(directionOf(fill({ taker_position_size_before: before })), "Flip to Long");
});

test("a zero position needs an explicit sign change to mean open", () => {
  const zero = { taker_position_size_before: "0.0" };
  assert.equal(directionOf(fill(zero)), "Buy");
  assert.equal(directionOf(fill({ ...zero, taker_position_sign_changed: true })), "Open Long");
});

test("missing size before a trade leaves direction unknown", () => {
  assert.equal(directionOf(fill({ taker_position_size_before: undefined, taker_position_sign_changed: true })), "Buy");
});

test("spot trades never imply a perp position", () => {
  assert.equal(directionOf(fill({ market_kind: "spot" })), "Buy");
});

const empty: Activity = { feed: [], popups: [] };

test("a burst shows its newest fill and never extends its first deadline", () => {
  const first = addActivity(empty, "a", [fill()], 0);
  const next = addActivity(first, "a", [fill({ trade_id: 3 }), fill({ trade_id: 2 })], 4_900);
  assert.deepEqual(next.popups.map((p) => [p.count, p.fill.trade.trade_id, p.until]), [[3, 3, 5_000]]);
  assert.equal(addActivity(next, "a", [fill({ trade_id: 4 })], 5_000).popups[0]!.count, 1);
});

test("only three wallets can have a popup at once", () => {
  const result = ["a", "b", "c", "d"].reduce((held, address, id) =>
    addActivity(held, address, [fill({ trade_id: id })], id), empty);
  assert.deepEqual(result.popups.map((p) => p.address), ["c", "b", "a"]);
});

test("late arrivals cannot displace the newest 40 fills", () => {
  const fills = Array.from({ length: 40 }, (_, id) => fill({ trade_id: id, timestamp: id + 1 }));
  const held = addActivity(empty, "a", fills, 0);
  const { feed } = addActivity(held, "b", [fill({ trade_id: 42, timestamp: 0 })], 1);
  assert.equal(feed.length, 40);
  assert.deepEqual([feed[0]!.fill.trade.trade_id, feed.at(-1)!.fill.trade.trade_id], [39, 0]);
});

test("relative time ticks from exchange milliseconds and tolerates clock skew", () => {
  assert.equal(ago(1000, 900), "0s ago");
  assert.equal(ago(1000, 3999), "2s ago");
  assert.equal(ago(1000, 61000), "1m ago");
});
