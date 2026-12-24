"use client";

import { AddressForm, TrackButton } from "../components/address-form.tsx";
import { Mark } from "../components/mark.tsx";
import { useWatchlist } from "../hooks/use-watchlist.tsx";
import { EXAMPLE_WALLET } from "../lib/address.ts";
import { shortAddress } from "../lib/format.ts";

export default function Home() {
  const { error } = useWatchlist();
  return (
    <section className="home">
      <Mark size={72} lit={!error} />
      <h1>Track a Lighter wallet</h1>
      <p>
        Follow live positions, fills and PnL across a wallet and its subaccounts.
        Tracking continues while the server runs, even after you close this tab.
      </p>
      <AddressForm />
      <p className="example">
        No address at hand? <TrackButton address={EXAMPLE_WALLET}>Track {shortAddress(EXAMPLE_WALLET)}</TrackButton>,
        an active mainnet wallet.
      </p>
      {error && (
        <p className="notice" data-tone="warn" role="status">
          {error} Start it with <code>make run</code> in the repository root. This page reconnects by itself.
        </p>
      )}
    </section>
  );
}
