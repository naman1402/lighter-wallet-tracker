"use client";

import { useCallback, useEffect, useState } from "react";
import { useWatchlist } from "./use-watchlist.tsx";
import { ApiError, messageOf, request } from "../lib/api.ts";
import type { Fill, Frame, Payment, Wallet } from "../lib/types.ts";
import { applyFrame } from "../lib/wallet.ts";

/** Busy accounts send dozens of frames a second. */
const FLUSH_MS = 100;
const HISTORY_COOLDOWN_MS = 1_000;
const MAX_RETRY_MS = 15_000;

export type Link = "connecting" | "live" | "reconnecting" | "untracked";

/** Rows of a wallet's newest fills or funding. On a failed refresh the rows held stay. */
export type Recent<T> = { rows: T[] | null; error: string | null };

const NOTHING = { rows: null, error: null };

/** Follows one tracked wallet until unmount. Never starts or stops tracking on the server. */
export function useWallet(address: string) {
  const { wallets } = useWatchlist();
  const [link, setLink] = useState<Link>("connecting");
  const [wallet, setWallet] = useState<Wallet | null>(null);
  const [fills, setFills] = useState<Recent<Fill>>(NOTHING);
  const [funding, setFunding] = useState<Recent<Payment>>(NOTHING);
  const [error, setError] = useState<string | null>(null);
  const [updatedAt, setUpdatedAt] = useState<number | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    const path = `/wallets/${address}`;
    const abort = new AbortController();
    const { signal } = abort;
    let socket: WebSocket | undefined;
    let frames: Frame[] = [];
    let flushTimer: ReturnType<typeof setTimeout> | undefined;
    let retryTimer: ReturnType<typeof setTimeout> | undefined;
    let failures = 0;

    // Refetching beats merging streamed fills here: the tracker already joined them with the
    // REST copies, which alone carry the side, action and realized PnL.
    const refreshFills = coalesced(signal, async () => {
      const page = await request<{ trades: Fill[] }>(`${path}/trades`, { signal });
      setFills({ rows: page.trades, error: null });
    }, (error) => setFills((held) => ({ ...held, error })));
    const refreshFunding = coalesced(signal, async () => {
      const page = await request<{ payments: Payment[] }>(`${path}/funding`, { signal });
      setFunding({ rows: page.payments, error: null });
    }, (error) => setFunding((held) => ({ ...held, error })));

    const flush = () => {
      flushTimer = undefined;
      const batch = frames;
      frames = [];
      setWallet((held) => batch.reduce(applyFrame, held));
      setUpdatedAt(Date.now());
      setLink("live");
      setError(null);
      failures = 0;
      const resynced = batch.some((f) => f.type === "snapshot");
      const deltas = batch.flatMap((f) => (f.type === "account" ? f.data : []));
      if (resynced || deltas.some((d) => Object.keys(d.trades).length)) void refreshFills();
      if (resynced || deltas.some((d) => Object.keys(d.funding_histories).length)) void refreshFunding();
    };

    const retry = () => {
      setLink("reconnecting");
      retryTimer = setTimeout(connect, Math.min(1_000 * 2 ** failures++, MAX_RETRY_MS));
    };

    // The request tells an untracked wallet from an outage. A refused WebSocket hides its status.
    const connect = async () => {
      try {
        const held = await request<Wallet>(path, { signal });
        if (signal.aborted) return;
        setWallet(held);
        setLink((l) => (l === "untracked" ? "connecting" : l));
        setUpdatedAt(Date.now());
      } catch (cause) {
        if (signal.aborted) return;
        if (cause instanceof ApiError && cause.status === 404) return setLink("untracked");
        setError(messageOf(cause));
        return retry();
      }
      socket = new WebSocket(`/api${path}/ws`);
      socket.onmessage = ({ data }) => {
        frames.push(JSON.parse(data));
        flushTimer ??= setTimeout(flush, FLUSH_MS);
      };
      socket.onclose = () => {
        if (signal.aborted) return;
        clearTimeout(flushTimer);
        if (frames.length) flush();
        setError("The live connection closed.");
        retry();
      };
    };
    void connect();

    return () => {
      abort.abort();
      clearTimeout(flushTimer);
      clearTimeout(retryTimer);
      socket?.close();
    };
  }, [address, attempt]);

  // The same address may be tracked in the sidebar or another tab while previewing.
  useEffect(() => {
    if (link === "untracked" && wallets?.includes(address)) setAttempt((n) => n + 1);
  }, [link, wallets, address]);

  const reconnect = useCallback(() => {
    setLink("connecting");
    setAttempt((n) => n + 1);
  }, []);

  return { link, wallet, fills, funding, error, updatedAt, reconnect };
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
