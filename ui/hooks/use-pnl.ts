"use client";

import { useEffect, useEffectEvent, useRef, useState } from "react";
import { messageOf, request } from "../lib/api.ts";
import { RANGES, type Live, type Range } from "../lib/pnl.ts";
import type { WalletPnl } from "../lib/types.ts";

/** Every load costs one Lighter request per account from the quota live tracking needs. */
const FRESH_MS = 5 * 60_000;
const REFRESH_COOLDOWN_MS = 60_000;

type Loaded = { range: Range; pnl: WalletPnl; at: number };

const cache = new Map<string, { asked: number; loaded: Promise<Loaded> }>();

function load(address: string, range: Range, key: string) {
  for (const [id, entry] of cache) {
    if (Date.now() - entry.asked >= FRESH_MS) cache.delete(id);
  }
  const held = cache.get(key);
  if (held) return held;
  const { days, resolution } = RANGES[range];
  const start = days ? Math.floor(Date.now() / 1000) - days * 86_400 : 0;
  const loaded = request<WalletPnl>(`/wallets/${address}/pnl?start=${start}&resolution=${resolution}`)
    .then((pnl) => ({ range, pnl, at: Date.now() }));
  const entry = { asked: Date.now(), loaded };
  cache.set(key, entry);
  loaded.catch(() => cache.get(key) === entry && cache.delete(key));
  return entry;
}

/**
 * Trading PnL of a range, loaded when it is first shown and never on stream events. In a visible
 * tab it loads again after `every` milliseconds, or only on `refresh` when that is null.
 * `base` is `live` as it was at the load, or null for a load from before this mount.
 */
export function usePnl(address: string, scope: string, range: Range, enabled: boolean, every: number | null, live: Live) {
  const key = `${address}/${scope}/${range}`;
  const [shown, setShown] = useState<(Loaded & { base: Live | null }) | null>(null);
  const bases = useRef(new Map<string, Live>());
  const latest = useEffectEvent(() => live);
  const [failed, setFailed] = useState<{ range: Range; message: string } | null>(null);
  const [loading, setLoading] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [cooling, setCooling] = useState(false);

  const refresh = () => {
    cache.delete(key);
    setAttempt((n) => n + 1);
  };

  useEffect(() => {
    if (!enabled) {
      setLoading(false);
      return;
    }
    let current = true;
    const started = Date.now();
    setLoading(true);
    setFailed(null);
    const { asked, loaded } = load(address, range, key);
    loaded
      .then(
        (loaded) => {
          if (loaded.at >= started) bases.current.set(key, latest());
          if (current) setShown({ ...loaded, base: bases.current.get(key) ?? null });
        },
        (cause) => current && setFailed({ range, message: messageOf(cause) }),
      )
      .finally(() => current && setLoading(false));

    // Counted from the last request, so a failed load is not retried early. A hidden tab waits.
    let due = false;
    const correct = () => {
      if (due && !document.hidden) refresh();
    };
    const timer = every === null ? undefined : setTimeout(() => {
      due = true;
      correct();
    }, asked + every - Date.now());
    document.addEventListener("visibilitychange", correct);
    return () => {
      current = false;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", correct);
    };
  }, [address, range, key, enabled, every, attempt]);

  useEffect(() => {
    if (!shown) return;
    const left = shown.at + REFRESH_COOLDOWN_MS - Date.now();
    setCooling(left > 0);
    const timer = setTimeout(() => setCooling(false), left);
    return () => clearTimeout(timer);
  }, [shown]);

  return { shown, loading, cooling, refresh, error: failed?.range === range ? failed.message : null };
}
