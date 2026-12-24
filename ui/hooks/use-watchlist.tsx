"use client";

import { createContext, useCallback, useContext, useEffect, useState } from "react";
import { ApiError, messageOf, request } from "../lib/api.ts";

const POLL_MS = 15_000;

/** The wallets the tracker follows. The list lives on the server, so other tabs change it too. */
function useServerWatchlist() {
  const [wallets, setWallets] = useState<string[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      setWallets((await request<{ wallets: string[] }>("/wallets")).wallets);
      setError(null);
    } catch (cause) {
      setError(messageOf(cause));
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = setInterval(() => document.hidden || void refresh(), POLL_MS);
    return () => clearInterval(timer);
  }, [refresh]);

  const add = async (address: string) => {
    await request(`/wallets/${address}`, { method: "PUT" });
    await refresh();
  };

  const remove = async (address: string) => {
    try {
      await request(`/wallets/${address}`, { method: "DELETE" });
    } catch (cause) {
      // Another tab was faster.
      if (!(cause instanceof ApiError && cause.status === 404)) throw cause;
    }
    await refresh();
  };

  return { wallets, error, add, remove };
}

const Watchlist = createContext<ReturnType<typeof useServerWatchlist> | null>(null);

export function WatchlistProvider({ children }: { children: React.ReactNode }) {
  return <Watchlist value={useServerWatchlist()}>{children}</Watchlist>;
}

export function useWatchlist() {
  const watchlist = useContext(Watchlist);
  if (!watchlist) throw new Error("useWatchlist needs a WatchlistProvider");
  return watchlist;
}
