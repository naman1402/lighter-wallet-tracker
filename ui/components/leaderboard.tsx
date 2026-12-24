"use client";

import Link from "next/link";
import { useEffect, useState } from "react";
import { useWatchlist } from "../hooks/use-watchlist.tsx";
import { messageOf, request } from "../lib/api.ts";
import { normalizeAddress } from "../lib/address.ts";
import { compactUsd, dateTime, shortAddress, signedCompactUsd } from "../lib/format.ts";
import { TrackButton } from "./address-form.tsx";
import { Signed } from "./ui.tsx";

type Board = {
  updated_at: number;
  entries: { rank: number; l1_address: string; pnl: string; volume: string; account_value: string }[];
};

export function Leaderboard() {
  const { error } = useWatchlist();
  const [metric, setMetric] = useState("pnl");
  const [period, setPeriod] = useState("24h");

  return (
    <section className="board" aria-label="Top wallets">
      <div className="toolbar">
        <div className="tabs">
          <button aria-pressed={metric === "pnl"} onClick={() => setMetric("pnl")}>Top PnL</button>
          <button aria-pressed={metric === "volume"} onClick={() => setMetric("volume")}>Top Volume</button>
        </div>
        <div className="tabs">
          {["24h", "7d", "30d"].map((p) => (
            <button key={p} aria-pressed={period === p} onClick={() => setPeriod(p)}>{p.toUpperCase()}</button>
          ))}
        </div>
      </div>
      {/* Remounting when the backend returns reloads the rankings and keeps the tabs. */}
      {!error && <Rankings key={metric + period} query={`sort_by=${metric}&time_window=${period}`} />}
    </section>
  );
}

function Rankings({ query }: { query: string }) {
  const { wallets } = useWatchlist();
  const [board, setBoard] = useState<Board | null>(null);
  const [error, setError] = useState("");
  const [attempt, retry] = useState(0);

  useEffect(() => {
    const abort = new AbortController();
    request<Board>(`/leaderboard?${query}`, { signal: abort.signal })
      .then((data) => { if (!abort.signal.aborted) setBoard(data); })
      .catch((cause) => { if (!abort.signal.aborted) setError(messageOf(cause)); });
    return () => abort.abort();
  }, [query, attempt]);

  if (error) return (
    <p className="blank" role="alert">
      Rankings unavailable. {error}{" "}
      <button className="link" onClick={() => { setError(""); retry(attempt + 1); }}>Try again</button>
    </p>
  );
  if (!board) return <p className="blank" role="status">Loading rankings…</p>;
  const entries = board.entries.flatMap((entry) => {
    const address = normalizeAddress(entry.l1_address);
    return address ? [{ ...entry, address }] : [];
  });
  if (!entries.length) return <p className="blank" role="status">No rankings for this period.</p>;

  return (
    <>
      <div className="scroll">
        <table>
          <thead>
            <tr><th>#</th><th>Wallet</th><th>PnL</th><th>Volume</th><th>Account value</th><th aria-label="Tracking" /></tr>
          </thead>
          <tbody>
            {entries.map((entry) => {
              const { address } = entry;
              const href = `/w/${address}`;
              return (
                <tr key={address}>
                  <td>{entry.rank}</td>
                  <td><Link href={href} title={address} prefetch={false}>{shortAddress(address)}</Link></td>
                  <td><Signed value={entry.pnl} format={signedCompactUsd} /></td>
                  <td title={entry.volume}>{compactUsd(entry.volume)}</td>
                  <td title={entry.account_value}>{compactUsd(entry.account_value)}</td>
                  <td>{wallets?.includes(address)
                    ? <Link className="link" href={href} aria-label={`View ${address}`}>View</Link>
                    : <TrackButton address={address}>Track</TrackButton>}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <footer className="foot">
        <span>Open a wallet to preview it, or track it for live updates.</span>
        <time dateTime={new Date(board.updated_at * 1000).toISOString()}>Updated {dateTime(board.updated_at * 1000)}</time>
      </footer>
    </>
  );
}
