import { sign, subtract } from "./decimal.ts";
import type { Fill, Frame, StreamTrade, Wallet } from "./types.ts";
import { fillKey } from "./wallet.ts";

export type Entry = { address: string; fill: Fill };
export type Popup = Entry & { count: number; until: number };

function positionAction(trade: StreamTrade, side: Fill["side"]): Fill["action"] {
  if (trade.market_kind !== "perps" || trade.is_maker_ask == null) return null;
  const taker = (side === "buy") === trade.is_maker_ask;
  const before = taker ? trade.taker_position_size_before : trade.maker_position_size_before;
  const changed = taker ? trade.taker_position_sign_changed : trade.maker_position_sign_changed;
  if (!before) return null;
  // Lighter also sends zero for missing history. Only a sign change confirms an open.
  if (!sign(before)) return changed ? "open" : null;
  if ((sign(before) > 0) === (side === "buy")) return "increase";
  const difference = sign(subtract(trade.size, before.replace(/^-/, "")));
  return difference < 0 ? "reduce" : difference === 0 ? "close" : "flip";
}

/** The set belongs to one wallet and survives socket reconnects. */
export function liveFills(frames: Frame[], seen: Set<string>): Fill[] {
  const fills: Fill[] = [];
  for (const frame of frames) {
    if (frame.type !== "account") continue;
    const { account, trades } = frame.data;
    for (const trade of Object.values(trades).flat()) {
      for (const side of ["buy", "sell"] as const) {
        if ((side === "buy" ? trade.bid_account_id : trade.ask_account_id) !== account) continue;
        const fill = { account_index: account, side, trade, action: positionAction(trade, side), realized_pnl: null };
        const key = fillKey(fill);
        if (seen.has(key)) continue;
        seen.add(key);
        if (seen.size > 4_096) seen.delete(seen.values().next().value!);
        fills.push(fill);
      }
    }
  }
  return fills;
}

export function changedPositions(wallet: Wallet | null, frame: Frame): string[] {
  if (frame.type !== "account") return [];
  const { account, positions } = frame.data;
  const held = wallet?.accounts.find((a) => a.account.account_index === account);
  if (!held) return [];
  return Object.values(positions).flatMap((p) => {
    if (!sign(p.position)) return [];
    const old = held.account.positions.find((o) => o.market_id === p.market_id);
    return !old || old.sign !== p.sign || sign(subtract(old.position, p.position)) ? [`${account}-${p.market_id}`] : [];
  });
}

const newest = (a: Entry, b: Entry) =>
  b.fill.trade.timestamp - a.fill.trade.timestamp || b.fill.trade.trade_id - a.fill.trade.trade_id;

export type Activity = { feed: Entry[]; popups: Popup[] };

export function addActivity(held: Activity, address: string, fills: Fill[], now: number): Activity {
  if (!fills.length) return held;
  const entries = fills.map((fill) => ({ address, fill })).sort(newest);
  const latest = entries[0]!;
  const active = held.popups.filter((p) => p.until > now);
  const burst = active.find((p) => p.address === address);
  const popup = {
    address,
    fill: burst && newest(burst, latest) < 0 ? burst.fill : latest.fill,
    count: (burst?.count ?? 0) + entries.length,
    // A busy wallet must still time out, even if it never stops filling.
    until: burst?.until ?? now + 5_000,
  };
  return {
    feed: [...entries, ...held.feed].sort(newest).slice(0, 40),
    // A fourth wallet waits for a free slot: evicting a running popup would make them all flicker.
    popups: burst ? active.map((p) => p === burst ? popup : p) : active.length < 3 ? [popup, ...active] : active,
  };
}

export function ago(timestamp: number, now: number) {
  const seconds = Math.max(0, Math.floor((now - timestamp) / 1_000));
  if (seconds < 60) return `${seconds}s ago`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ago`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h ago`;
  return `${Math.floor(seconds / 86400)}d ago`;
}
