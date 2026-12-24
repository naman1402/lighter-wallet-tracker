import assert from "node:assert/strict";
import { test } from "node:test";
import { changedPositions } from "../lib/activity.ts";
import type { AccountDelta, Asset, Fill, FillPage, Position, TrackedAccount, Wallet } from "../lib/types.ts";
import { appendFills, applyFrame, assetsOf, directionOf, fillKey, groupFills, marketsOf, realizedOf, summaryOf, totalsOf, worstCoverage } from "../lib/wallet.ts";

const position = (market_id: number, sign: number, size: string, value: string): Position => ({
  market_id,
  symbol: `M${market_id}`,
  sign,
  position: size,
  avg_entry_price: "1",
  position_value: value,
  unrealized_pnl: "0.1",
  liquidation_price: "0",
  initial_margin_fraction: "5.00",
  margin_mode: 0,
});

const asset = (asset_id: number, balance: string): Asset => ({
  asset_id,
  symbol: `A${asset_id}`,
  balance,
  locked_balance: "0.00",
  margin_balance: "0",
});

const tracked = (account_index: number, positions: Position[], assets: Asset[] = []): TrackedAccount => ({
  account: {
    account_index,
    account_type: 0,
    account_trading_mode: 0,
    collateral: "10",
    available_balance: "5",
    total_asset_value: "20.1",
    cross_asset_value: "20",
    positions,
    assets,
  },
  stats: null,
  live: true,
  stats_live: true,
  trades: "continuous",
  funding: "continuous",
});

const wallet = (...accounts: TrackedAccount[]): Wallet => ({ address: "0x", resolved: true, error: null, omitted: [], accounts });

const delta = (account: number, change: Partial<AccountDelta>) => ({
  type: "account" as const,
  data: { account, assets: null, positions: {}, trades: {}, funding_histories: {}, ...change },
});

test("a delta updates, adds and closes positions of its account only", () => {
  const before = wallet(tracked(1, [position(7, 1, "2", "20"), position(8, 1, "1", "5")]), tracked(2, [position(7, -1, "1", "10")]));
  const positions = { 7: position(7, 1, "0.000", "0"), 8: position(8, 1, "3", "15"), 9: position(9, -1, "1", "4") };

  const after = applyFrame(before, delta(1, { positions }))!;

  assert.deepEqual(after.accounts[0]!.account.positions.map((p) => [p.market_id, p.position]), [[8, "3"], [9, "1"]]);
  assert.equal(after.accounts[1], before.accounts[1]);
});

test("price changes and decimal formatting leave a position quiet", () => {
  const held = wallet(tracked(1, [position(7, 1, "2", "20")]));
  const tick = { ...position(7, 1, "2.00", "21"), unrealized_pnl: "1.1" };
  assert.deepEqual(changedPositions(held, delta(1, { positions: { 7: tick } })), []);
});

test("new positions, size changes and flips pulse on their own account", () => {
  const held = wallet(tracked(1, [position(7, 1, "2", "20"), position(8, 1, "1", "5")]));
  const positions = { 7: position(7, -1, "2", "20"), 8: position(8, 1, "3", "15"), 9: position(9, -1, "1", "4") };
  assert.deepEqual(changedPositions(held, delta(1, { positions })), ["1-7", "1-8", "1-9"]);
});

test("null assets mean unchanged, and an emptied balance disappears", () => {
  const before = wallet(tracked(1, [], [asset(3, "5")]));
  assert.equal(applyFrame(before, delta(1, {}))!.accounts[0]!.account.assets.length, 1);
  assert.equal(applyFrame(before, delta(1, { assets: { 3: asset(3, "0.00") } }))!.accounts[0]!.account.assets.length, 0);
});

test("stats without cross figures keep the held collateral", () => {
  const stats = { cross_stats: null, portfolio_value: "33", available_balance: "4", margin_usage: "2", account_trading_mode: 1 };
  const { account } = applyFrame(wallet(tracked(1, [])), { type: "stats", account: 1, stats })!.accounts[0]!;
  assert.deepEqual([account.total_asset_value, account.available_balance, account.collateral], ["33", "4", "10"]);
});

test("a snapshot replaces the wallet and nothing else creates one", () => {
  const next = wallet(tracked(2, []));
  assert.equal(applyFrame(wallet(tracked(1, [])), { type: "snapshot", wallet: next }), next);
  assert.equal(applyFrame(null, delta(1, {})), null);
});

test("combined figures add accounts up and net opposite positions", () => {
  const accounts = [tracked(1, [position(7, 1, "2", "20")], [asset(3, "0.1")]), tracked(2, [position(7, -1, "1", "30.5")], [asset(3, "0.2")])];
  const held = accounts.map((a) => a.account);
  const { equity, long, short, net } = totalsOf(held);
  assert.deepEqual({ equity, long, short, net }, { equity: "40.2", long: "20", short: "-30.5", net: "-10.5" });
  assert.deepEqual(marketsOf(held), [{ symbol: "M7", net: "-10.5" }]);
  assert.equal(assetsOf(held)[0]!.balance, "0.3");
});

test("unknown realized PnL counts as pending, never as zero", () => {
  const fill = (realized_pnl: string | null) => ({ realized_pnl }) as Fill;
  assert.deepEqual(realizedOf([fill("1.5"), fill(null), fill("-0.5")]), { confirmed: "1", pending: 1 });
  assert.deepEqual(realizedOf([fill(null)]), { confirmed: null, pending: 1 });
});

const fillPage = (ids: number[]): FillPage => ({
  trades: ids.map((trade_id) => ({ account_index: 2, side: "buy", trade: { trade_id } }) as Fill),
  has_older: true,
});

test("an older page is dropped when the fills it continues have changed", () => {
  const held = fillPage([6, 5]);
  assert.equal(appendFills(held, "4:2:buy", fillPage([3])), held);
  assert.deepEqual(appendFills(held, "5:2:buy", fillPage([4]))!.trades.map((f) => f.trade.trade_id), [6, 5, 4]);
  assert.equal(fillKey(held.trades.at(-1)!), "5:2:buy");
});

test("partial fills of one order become one row", () => {
  const fill = (trade_id: number, bid_id: string, size: string, usd_amount: string, realized_pnl: string | null) =>
    ({
      account_index: 2,
      side: "buy",
      action: "reduce",
      realized_pnl,
      trade: { trade_id, bid_id, ask_id: `${trade_id}`, market_id: 1, type: "trade", size, usd_amount, is_maker_ask: false },
    }) as Fill;
  const fills = [
    fill(9, "70", "0.1", "10", "1.5"), fill(8, "71", "5", "500", "0"), fill(7, "70", "0.2", "23", null),
    fill(6, "70", "0.1", "11", "-0.5"), fill(5, "0", "1", "1", "0"), fill(4, "0", "1", "1", "0"),
  ];

  const groups = groupFills(fills);

  assert.deepEqual(groups.map((g) => g.map((f) => f.trade.trade_id)), [[9, 7, 6], [8], [5], [4]]);
  assert.deepEqual(summaryOf(groups[0]!), { size: "0.4", value: "44", price: 110, role: "Maker", confirmed: "1", pending: 1 });
});

test("a direction names what the fill did to the position", () => {
  const direction = (side: string, action: string | null) => directionOf({ side, action } as Fill);
  assert.equal(direction("buy", "reduce"), "Reduce Short");
  assert.equal(direction("sell", "reduce"), "Reduce Long");
  assert.equal(direction("buy", "flip"), "Flip to Long");
  assert.equal(direction("sell", null), "Sell");
});

test("one account with a gap marks the whole history", () => {
  assert.equal(worstCoverage(["continuous", "gap", "syncing"]), "gap");
  assert.equal(worstCoverage(["continuous"]), "continuous");
});
