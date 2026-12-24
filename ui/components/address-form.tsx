"use client";

import { useRouter } from "next/navigation";
import { useId, useState } from "react";
import { useWatchlist } from "../hooks/use-watchlist.tsx";
import { normalizeAddress } from "../lib/address.ts";
import { messageOf } from "../lib/api.ts";

/** Starts tracking on the server, then opens the wallet. */
function useTrack() {
  const { add } = useWatchlist();
  const router = useRouter();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const track = async (input: string) => {
    const address = normalizeAddress(input);
    if (!address) {
      setError("Enter 0x followed by 40 hex digits.");
      return false;
    }
    setBusy(true);
    setError(null);
    try {
      await add(address);
      router.push(`/w/${address}`);
      return true;
    } catch (cause) {
      setError(messageOf(cause));
      return false;
    } finally {
      setBusy(false);
    }
  };
  return { track, busy, error };
}

export function AddressForm() {
  const { track, busy, error } = useTrack();
  const [input, setInput] = useState("");
  const errorId = useId();
  return (
    <form
      className="address-form"
      onSubmit={async (event) => {
        event.preventDefault();
        if (await track(input)) setInput("");
      }}
    >
      <div>
        <input
          value={input}
          onChange={(event) => setInput(event.target.value)}
          placeholder="0x address"
          aria-label="Ethereum address"
          aria-invalid={!!error}
          aria-describedby={error ? errorId : undefined}
          autoComplete="off"
          autoCapitalize="off"
          spellCheck={false}
        />
        <button className="primary" disabled={busy || !input.trim()}>
          {busy ? "Adding" : "Track"}
        </button>
      </div>
      {error && <p id={errorId} className="field-error" role="alert">{error}</p>}
    </form>
  );
}

export function TrackButton(props: { address: string; onTracked?: () => void; children: React.ReactNode }) {
  const { track, busy, error } = useTrack();
  return (
    <>
      <button
        className="link"
        aria-label={`${props.children} ${props.address}`}
        disabled={busy}
        onClick={async () => (await track(props.address)) && props.onTracked?.()}
      >
        {props.children}
      </button>
      {error && <span className="field-error" role="alert"> {error}</span>}
    </>
  );
}
