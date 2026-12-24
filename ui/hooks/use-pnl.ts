"use client";

import { useEffect, useState } from "react";
import { messageOf, request } from "../lib/api.ts";
import { RANGES, type Range } from "../lib/pnl.ts";
import type { WalletPnl } from "../lib/types.ts";

/** Every load costs one Lighter request per account from the quota live tracking needs. */
const FRESH_MS = 5 * 60_000;
const REFRESH_COOLDOWN_MS = 60_000;

type Loaded = { range: Range; pnl: WalletPnl; at: number };

const cache = new Map<string, { asked: number; loaded: Promise<Loaded> }>();

function load(address: string, range: Range, key: string): Promise<Loaded> {
  for (const [id, entry] of cache) {
    if (Date.now() - entry.asked >= FRESH_MS) cache.delete(id);
  }
  const held = cache.get(key);
  if (held) return held.loaded;
  const { days, resolution } = RANGES[range];
  const start = days ? Math.floor(Date.now() / 1000) - days * 86_400 : 0;
  const loaded = request<WalletPnl>(`/wallets/${address}/pnl?start=${start}&resolution=${resolution}`)
    .then((pnl) => ({ range, pnl, at: Date.now() }));
  const entry = { asked: Date.now(), loaded };
  cache.set(key, entry);
  loaded.catch(() => cache.get(key) === entry && cache.delete(key));
  return loaded;
}

/** Trading PnL of a range, loaded when it is first shown and never on stream events. */
export function usePnl(address: string, scope: string, range: Range, enabled: boolean) {
  const key = `${address}/${scope}/${range}`;
  const [shown, setShown] = useState<Loaded | null>(null);
  const [failed, setFailed] = useState<{ range: Range; message: string } | null>(null);
  const [loading, setLoading] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [cooling, setCooling] = useState(false);

  useEffect(() => {
    if (!enabled) {
      setLoading(false);
      return;
    }
    let current = true;
    setLoading(true);
    setFailed(null);
    load(address, range, key)
      .then(
        (loaded) => current && setShown(loaded),
        (cause) => current && setFailed({ range, message: messageOf(cause) }),
      )
      .finally(() => current && setLoading(false));
    return () => {
      current = false;
    };
  }, [address, range, key, enabled, attempt]);

  useEffect(() => {
    if (!shown) return;
    const left = shown.at + REFRESH_COOLDOWN_MS - Date.now();
    setCooling(left > 0);
    const timer = setTimeout(() => setCooling(false), left);
    return () => clearTimeout(timer);
  }, [shown]);

  const refresh = () => {
    cache.delete(key);
    setAttempt((n) => n + 1);
  };

  return { shown, loading, cooling, refresh, error: failed?.range === range ? failed.message : null };
}
