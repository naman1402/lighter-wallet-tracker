"use client";

import { useEffect, useRef, useState } from "react";
import { INITIAL, useViewer } from "./use-live.tsx";
import { messageOf, request } from "../lib/api.ts";
import { sum } from "../lib/decimal.ts";
import type { Fill, FillPage, Payment, Wallet } from "../lib/types.ts";
import { appendFills, fillKey } from "../lib/wallet.ts";

const HISTORY_COOLDOWN_MS = 1_000;

/** Rows of a wallet's newest fills or funding. On a failed refresh the rows held stay. */
export type Recent<T> = { rows: T[] | null; error: string | null };

export type RecentFills = Recent<Fill> & { hasOlder: boolean; loadOlder: () => Promise<void> };

const NOTHING = { rows: null, error: null };

/** Follows one tracked wallet until unmount. Never starts or stops tracking on the server. */
export function useWallet(address: string) {
  const setViewer = useViewer();
  const [state, setState] = useState(INITIAL);
  const [counts, setCounts] = useState(new Map<number, number>());
  /** When the stream last moved each account's portfolio value. */
  const [changed, setChanged] = useState(new Map<number, number>());
  /** USD volume per account of all live fills, and of the spot ones. */
  const [volumes, setVolumes] = useState({ volume: new Map<number, string>(), spot: new Map<number, string>() });
  /** Snapshots received: after the first, each one closes a gap in the stream. */
  const [resyncs, setResyncs] = useState(0);
  const [flashes, setFlashes] = useState(new Map<string, number>());
  const [fills, setFills] = useState<FillPage | null>(null);
  const [fillsError, setFillsError] = useState<string | null>(null);
  /** Pages of fills on show: the newest, plus one per "Load older". */
  const pages = useRef(1);
  const [funding, setFunding] = useState<Recent<Payment>>(NOTHING);

  useEffect(() => {
    const path = `/wallets/${address}`;
    const abort = new AbortController();
    const { signal } = abort;
    let pending = new Set<string>();
    let held: Wallet | null = null;
    const timers = new Set<ReturnType<typeof setTimeout>>();

    const flash = (keys: string[]) => {
      if (!keys.length) return;
      const at = Date.now();
      setFlashes((held) => new Map([...held, ...keys.map((key) => [key, at] as const)]));
      const timer = setTimeout(() => {
        timers.delete(timer);
        setFlashes((held) => new Map([...held].filter(([, time]) => time > at)));
      }, 1_800);
      timers.add(timer);
    };

    // Only flash live identities once their rows arrive, even if a refresh was already in flight.
    const loadFills = coalesced(signal, async () => {
      // Every page on show is read again: the tracker fills in realized PnL and repairs gaps
      // in older rows too. The pages come from its memory, so this costs Lighter nothing.
      const requested = pending;
      pending = new Set();
      let page: FillPage;
      const trades: Fill[] = [];
      try {
        page = await request<FillPage>(`${path}/trades`, { signal });
        trades.push(...page.trades);
        for (let n = 1; n < pages.current && page.has_older; n++) {
          page = await request<FillPage>(`${path}/trades?before=${fillKey(trades.at(-1)!)}`, { signal });
          trades.push(...page.trades);
        }
      } catch (cause) {
        // The next refresh still owes these rows their highlight.
        for (const key of requested) pending.add(key);
        throw cause;
      }
      if (signal.aborted) return;
      flash(trades.map(fillKey).filter((key) => requested.has(key) || pending.delete(key)));
      setFills({ trades, has_older: page.has_older });
      setFillsError(null);
    }, setFillsError);
    const refreshFunding = coalesced(signal, async () => {
      const page = await request<{ payments: Payment[] }>(`${path}/funding`, { signal });
      setFunding({ rows: page.payments, error: null });
    }, (error) => setFunding((held) => ({ ...held, error })));

    setViewer({
      address,
      receive(state, { fills, positions, snapshot, funding }) {
        setState(state);
        const before = held;
        held = state.wallet;
        // A snapshot, or the wallet fetched before reconnecting, may carry a value as old as the last one.
        const moved = snapshot || state.link !== "live" ? [] : (held?.accounts ?? []).flatMap(({ account }) => {
          const old = before?.accounts.find((a) => a.account.account_index === account.account_index);
          return old && old.account.total_asset_value !== account.total_asset_value ? account.account_index : [];
        });
        if (moved.length) {
          const at = Date.now();
          setChanged((held) => new Map([...held, ...moved.map((id) => [id, at] as const)]));
        }
        if (snapshot) setResyncs((n) => n + 1);
        flash(positions);
        if (fills.length) {
          for (const fill of fills) pending.add(fillKey(fill));
          setCounts((held) => {
            const next = new Map(held);
            for (const { account_index: id } of fills) next.set(id, (next.get(id) ?? 0) + 1);
            return next;
          });
          setVolumes((held) => {
            const volume = new Map(held.volume);
            const spot = new Map(held.spot);
            for (const { account_index: id, trade } of fills) {
              volume.set(id, sum([volume.get(id) ?? "0", trade.usd_amount]));
              if (trade.market_kind === "spot") spot.set(id, sum([spot.get(id) ?? "0", trade.usd_amount]));
            }
            return { volume, spot };
          });
        }
        if (snapshot || fills.length) void loadFills();
        if (snapshot || funding) void refreshFunding();
      },
    });
    return () => {
      setViewer(null);
      abort.abort();
      for (const timer of timers) clearTimeout(timer);
    };
  }, [address, setViewer]);

  const loadOlder = async () => {
    const last = fills?.trades.at(-1);
    if (!last) return;
    const cursor = fillKey(last);
    const page = await request<FillPage>(`/wallets/${address}/trades?before=${cursor}`);
    pages.current += 1;
    setFills((held) => appendFills(held, cursor, page));
  };

  return {
    ...state,
    counts,
    changed,
    resyncs,
    volumes,
    flashes,
    fills: { rows: fills?.trades ?? null, error: fillsError, hasOlder: !!fills?.has_older, loadOlder },
    funding,
  };
}

/** Runs `load` at most once per cooldown, and once more when it was asked for meanwhile. */
function coalesced(signal: AbortSignal, load: () => Promise<void>, onError: (message: string) => void) {
  let running = false;
  let again = false;
  return async () => {
    again = true;
    if (running) return;
    running = true;
    while (again && !signal.aborted) {
      again = false;
      await load().catch((cause) => signal.aborted || onError(messageOf(cause)));
      await new Promise((resolve) => setTimeout(resolve, HISTORY_COOLDOWN_MS));
    }
    running = false;
  };
}
