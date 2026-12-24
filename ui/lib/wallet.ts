import { negate, sign, sum } from "./decimal.ts";
import type {
  Account,
  AccountDelta,
  Asset,
  Coverage,
  Fill,
  FillPage,
  Frame,
  Position,
  Stats,
  TrackedAccount,
  Wallet,
} from "./types.ts";

/** The wallet after one WebSocket frame. A snapshot replaces it, a delta changes one account. */
export function applyFrame(wallet: Wallet | null, frame: Frame): Wallet | null {
  if (frame.type === "snapshot") return frame.wallet;
  if (!wallet) return null;
  const changed = frame.type === "account" ? frame.data.account : frame.account;
  const accounts = wallet.accounts.map((held) => {
    if (held.account.account_index !== changed) return held;
    return frame.type === "account" ? applyDelta(held, frame.data) : applyStats(held, frame.stats);
  });
  return { ...wallet, accounts };
}

function applyDelta(held: TrackedAccount, delta: AccountDelta): TrackedAccount {
  const positions = upsert(held.account.positions, delta.positions, (p) => p.market_id);
  const assets = delta.assets && upsert(held.account.assets, delta.assets, (a) => a.asset_id);
  return {
    ...held,
    account: {
      ...held.account,
      positions: positions.filter((p) => sign(p.position)),
      assets: assets?.filter(holds) ?? held.account.assets,
    },
  };
}

/** The same fields the tracker takes over from the stream, so both agree between snapshots. */
function applyStats(held: TrackedAccount, stats: Stats): TrackedAccount {
  const cross = stats.cross_stats;
  return {
    ...held,
    stats,
    account: {
      ...held.account,
      total_asset_value: stats.portfolio_value,
      available_balance: stats.available_balance,
      account_trading_mode: stats.account_trading_mode,
      collateral: cross?.collateral ?? held.account.collateral,
      cross_asset_value: cross?.portfolio_value ?? held.account.cross_asset_value,
    },
  };
}

function upsert<T>(held: T[], changes: Record<string, T>, id: (item: T) => number): T[] {
  const items = new Map(held.map((item) => [id(item), item]));
  for (const item of Object.values(changes)) items.set(id(item), item);
  return [...items.values()];
}

function holds(asset: Asset): boolean {
  return [asset.balance, asset.locked_balance, asset.margin_balance].some(sign);
}

/** Position value, negative for a short. */
export function exposure(position: Position): string {
  return position.sign < 0 ? negate(position.position_value) : position.position_value;
}

export function totalsOf(accounts: Account[]) {
  const positions = accounts.flatMap((a) => a.positions);
  const exposures = positions.map(exposure);
  return {
    equity: sum(accounts.map((a) => a.total_asset_value)),
    available: sum(accounts.map((a) => a.available_balance)),
    collateral: sum(accounts.map((a) => a.collateral)),
    unrealized: sum(positions.map((p) => p.unrealized_pnl)),
    long: sum(exposures.filter((e) => sign(e) > 0)),
    short: sum(exposures.filter((e) => sign(e) < 0)),
    net: sum(exposures),
  };
}

/** Balances added up by asset. */
export function assetsOf(accounts: Account[]): Asset[] {
  const assets = new Map<number, Asset>();
  for (const asset of accounts.flatMap((a) => a.assets)) {
    const held = assets.get(asset.asset_id);
    assets.set(
      asset.asset_id,
      held
        ? {
            ...held,
            balance: sum([held.balance, asset.balance]),
            locked_balance: sum([held.locked_balance, asset.locked_balance]),
            margin_balance: sum([held.margin_balance, asset.margin_balance]),
          }
        : asset,
    );
  }
  return [...assets.values()];
}

/** Net exposure per market, largest first. */
export function marketsOf(accounts: Account[]): { symbol: string; net: string }[] {
  const markets = new Map<number, { symbol: string; net: string }>();
  for (const position of accounts.flatMap((a) => a.positions)) {
    const net = [exposure(position), markets.get(position.market_id)?.net ?? "0"];
    markets.set(position.market_id, { symbol: position.symbol, net: sum(net) });
  }
  return [...markets.values()].sort((a, b) => Math.abs(+b.net) - Math.abs(+a.net));
}

/** Identifies a row, and is the cursor for the fills after it. */
export const fillKey = ({ trade, account_index, side }: Fill) => `${trade.trade_id}:${account_index}:${side}`;

/** Adds the page asked for with `cursor`, unless a refresh has changed the last fill since. */
export function appendFills(held: FillPage | null, cursor: string, page: FillPage): FillPage | null {
  const last = held?.trades.at(-1);
  if (!held || !last || fillKey(last) !== cursor) return held;
  return { trades: [...held.trades, ...page.trades], has_older: page.has_older };
}

/** Realized PnL of exactly these fills. `confirmed` is null when no amount is known. */
export function realizedOf(fills: Fill[]): { confirmed: string | null; pending: number } {
  const known = fills.flatMap((fill) => fill.realized_pnl ?? []);
  return { confirmed: known.length ? sum(known) : null, pending: fills.length - known.length };
}

const DIRECTIONS: Record<NonNullable<Fill["action"]>, readonly [buy: string, sell: string]> = {
  open: ["Open Long", "Open Short"],
  increase: ["Increase Long", "Increase Short"],
  reduce: ["Reduce Short", "Reduce Long"],
  close: ["Close Short", "Close Long"],
  flip: ["Flip to Long", "Flip to Short"],
};

/** What a fill did to the position. Spot fills and unknown actions are a plain buy or sell. */
export function directionOf({ side, action }: Fill): string {
  const [buy, sell] = (action && DIRECTIONS[action]) ?? ["Buy", "Sell"];
  return side === "buy" ? buy : sell;
}

/** Puts the fills of one order that did the same thing together, at the place of the first. */
export function groupFills(fills: Fill[]): Fill[][] {
  // A plain loop: `Map.groupBy` is missing in browsers Next still supports.
  const groups = new Map<string, Fill[]>();
  for (const fill of fills) {
    const { account_index, side, trade } = fill;
    const order = side === "buy" ? trade.bid_id : trade.ask_id;
    // Fills without an order ID have nothing in common.
    const key = order === "0" ? fillKey(fill) : [account_index, order, trade.market_id, trade.type, directionOf(fill)].join(":");
    const group = groups.get(key);
    if (group) group.push(fill);
    else groups.set(key, [fill]);
  }
  return [...groups.values()];
}

/** The figures of one row that stands for these fills. `price` is their average. */
export function summaryOf(fills: Fill[]) {
  const size = sum(fills.map((f) => f.trade.size));
  const value = sum(fills.map((f) => f.trade.usd_amount));
  const makers = fills.filter((f) => f.trade.is_maker_ask === (f.side === "sell")).length;
  return {
    size,
    value,
    price: Number(value) / Number(size),
    role: makers === fills.length ? "Maker" : makers ? "Mixed" : "Taker",
    ...realizedOf(fills),
  };
}

/** The least trustworthy history among the accounts. */
export function worstCoverage(coverages: Coverage[]): Coverage {
  return (["gap", "syncing"] as const).find((c) => coverages.includes(c)) ?? "continuous";
}
