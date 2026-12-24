"use client";

import Link from "next/link";
import { useEffect, useEffectEvent, useState } from "react";
import type { Popup } from "../lib/activity.ts";
import { quantity, shortAddress, usd } from "../lib/format.ts";
import type { Fill } from "../lib/types.ts";
import { directionOf } from "../lib/wallet.ts";

export function TradeLine({ fill }: { fill: Fill }) {
  const { trade } = fill;
  return (
    <span className="trade-line">
      <strong className={fill.side === "buy" ? "up" : "down"}>{directionOf(fill)}</strong>{" "}
      <span className="num">{quantity(trade.size)} {trade.market_symbol}</span>{" "}
      <span className="price">
        @ <span className="num">{quantity(trade.price)}</span>{" · "}<span className="num">{usd(trade.usd_amount)}</span>
      </span>
    </span>
  );
}

type Dismiss = (address: string) => void;

export function Notifications({ popups, dismiss }: { popups: Popup[]; dismiss: Dismiss }) {
  return (
    <div className="notifications" aria-live="polite" aria-relevant="additions">
      {popups.slice(0, 3).map((popup) => (
        <Notification key={popup.address} popup={popup} dismiss={dismiss} />
      ))}
    </div>
  );
}

function Notification({ popup, dismiss }: { popup: Popup; dismiss: Dismiss }) {
  const { address, count, fill } = popup;
  const [held, setHeld] = useState(false);
  const expire = useEffectEvent(() => dismiss(address));
  // Later fills update the popup without restarting its clock, so a busy wallet still times out.
  useEffect(() => {
    if (held) return;
    const timer = setTimeout(expire, 5_000);
    return () => clearTimeout(timer);
  }, [held]);

  return (
    <div
      className="notification"
      onMouseEnter={() => setHeld(true)}
      onMouseLeave={() => setHeld(false)}
      onFocus={() => setHeld(true)}
      onBlur={() => setHeld(false)}
    >
      <Link href={`/w/${address}?tab=fills`} onClick={() => dismiss(address)} prefetch={false}>
        <span className="address">{shortAddress(address)}</span>
        <small>{count === 1 ? "New fill" : `Latest of ${count} fills`}</small>
        <TradeLine fill={fill} />
      </Link>
      <button aria-label={`Dismiss fills for ${shortAddress(address)}`} onClick={() => dismiss(address)}>×</button>
    </div>
  );
}
