"use client";

import { AddressForm } from "../components/address-form.tsx";
import { Mark } from "../components/mark.tsx";
import { useWatchlist } from "../hooks/use-watchlist.tsx";
import { LiveFeed } from "../components/live-feed.tsx";
import { Leaderboard } from "../components/leaderboard.tsx";

export default function Home() {
  const { error } = useWatchlist();
  return (
    <section className="home discover">
      <Mark size={44} lit={!error} />
      <h1>Track a Lighter wallet</h1>
      <p>
        Follow live positions, fills and PnL across a wallet and its subaccounts.
        Tracking continues while the server runs, even after you close this tab.
      </p>
      <AddressForm />
      {error && (
        <p className="notice" data-tone="warn" role="status">
          {error} Start it with <code>make run</code> in the repository root. This page reconnects by itself.
        </p>
      )}
      <LiveFeed />
      <Leaderboard />
    </section>
  );
}
