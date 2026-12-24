"use client";

import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { useState } from "react";
import { useWatchlist } from "../hooks/use-watchlist.tsx";
import { messageOf } from "../lib/api.ts";
import { shortAddress } from "../lib/format.ts";
import { AddressForm } from "./address-form.tsx";
import { Mark } from "./mark.tsx";

export function Sidebar() {
  const { wallets, error } = useWatchlist();
  const pathname = usePathname();
  return (
    <aside className="sidebar">
      <Link className="brand" href="/">
        <Mark size={24} lit={!error} />
        <span>Lighter tracker</span>
      </Link>
      {pathname !== "/" && <AddressForm />}
      <nav aria-label="Tracked wallets">
        <h2>
          Tracked <span>{wallets?.length ?? ""}</span>
        </h2>
        {error && <p className="field-error" role="status">{error}</p>}
        {!wallets && !error && <p className="empty">Loading</p>}
        {wallets?.length === 0 && <p className="empty">No wallets yet</p>}
        <ul>
          {wallets?.map((address) => (
            <WatchlistRow key={address} address={address} current={pathname === `/w/${address}`} />
          ))}
        </ul>
      </nav>
    </aside>
  );
}

function WatchlistRow({ address, current }: { address: string; current: boolean }) {
  const { remove } = useWatchlist();
  const router = useRouter();
  const [state, setState] = useState<"idle" | "asking" | "removing">("idle");
  const [error, setError] = useState<string | null>(null);

  const confirm = async () => {
    setState("removing");
    try {
      await remove(address);
      if (current) router.push("/");
    } catch (cause) {
      setError(messageOf(cause));
      setState("asking");
    }
  };

  if (state !== "idle") {
    return (
      <li className="asking">
        <span>{error ?? `Stop tracking ${shortAddress(address)}?`}</span>
        <button className="danger" autoFocus disabled={state === "removing"} onClick={confirm}>Remove</button>
        <button onClick={() => { setState("idle"); setError(null); }}>Keep</button>
      </li>
    );
  }
  return (
    <li>
      <Link href={`/w/${address}`} aria-current={current ? "page" : undefined} title={address}>
        {shortAddress(address)}
      </Link>
      <button className="remove" aria-label={`Stop tracking ${address}`} title="Stop tracking" onClick={() => setState("asking")}>
        <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="m1 1 8 8M9 1 1 9" /></svg>
      </button>
    </li>
  );
}
