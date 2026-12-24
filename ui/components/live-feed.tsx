"use client";

import Link from "next/link";
import { useEffect, useState } from "react";
import { useFeed, WATCH_LIMIT } from "../hooks/use-live.tsx";
import { useWatchlist } from "../hooks/use-watchlist.tsx";
import { ago } from "../lib/activity.ts";
import { dateTime, shortAddress } from "../lib/format.ts";
import { fillKey } from "../lib/wallet.ts";
import { TradeLine } from "./notifications.tsx";

export function LiveFeed() {
  const { wallets } = useWatchlist();
  const { entries: feed, live } = useFeed();
  const [now, setNow] = useState(Date.now);
  const active = feed.length > 0;
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1_000);
    return () => clearInterval(timer);
  }, [active]);

  if (!wallets) return null;
  return (
    <section className="feed" aria-label="Live activity">
      <h2>
        Live activity
        <span>
          {wallets.length > WATCH_LIMIT && `First ${WATCH_LIMIT} of `}
          {wallets.length} {wallets.length === 1 ? "wallet" : "wallets"}
          {live < Math.min(wallets.length, WATCH_LIMIT) && `, ${live} live`}
        </span>
      </h2>
      {active ? (
        <ul>
          {feed.map(({ address, fill }) => (
            <li key={fillKey(fill)}>
              <Link href={`/w/${address}?tab=fills`} prefetch={false}>
                <span className="address" title={address}>{shortAddress(address)}</span>
                <TradeLine fill={fill} />
                <time dateTime={new Date(fill.trade.timestamp).toISOString()} title={dateTime(fill.trade.timestamp)}>
                  {ago(fill.trade.timestamp, now)}
                </time>
              </Link>
            </li>
          ))}
        </ul>
      ) : (
        <p className="empty">{!wallets.length ? "Track a wallet to see its new fills here."
          : live ? "Waiting for the next fill from your tracked wallets." : "Connecting to your tracked wallets."}</p>
      )}
    </section>
  );
}
