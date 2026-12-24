"use client";

import Link from "next/link";
import { useEffect, useEffectEvent } from "react";
import type { Popup } from "../lib/activity.ts";
import { quantity, shortAddress } from "../lib/format.ts";
import type { Fill } from "../lib/types.ts";
import { directionOf } from "../lib/wallet.ts";

export function TradeLine({ fill }: { fill: Fill }) {
  const { trade } = fill;
  return (
    <span className="trade-line">
      <strong className={fill.side === "buy" ? "up" : "down"}>{directionOf(fill)}</strong>{" "}
      <span className="num">{quantity(trade.size)} {trade.market_symbol}</span>{" "}
      <span className="price">@ <span className="num">{quantity(trade.price)}</span></span>
    </span>
  );
}

type Dismiss = (popup: Popup) => void;

export function Notifications({ popups, dismiss }: { popups: Popup[]; dismiss: Dismiss }) {
  return (
    <div className="notifications" aria-live="polite" aria-relevant="additions">
      {popups.map((popup) => (
        <Notification key={`${popup.address}-${popup.until}`} popup={popup} dismiss={dismiss} />
      ))}
    </div>
  );
}

function Notification({ popup, dismiss }: { popup: Popup; dismiss: Dismiss }) {
  const { address, count, fill, until } = popup;
  const expire = useEffectEvent(() => dismiss(popup));
  useEffect(() => {
    const timer = setTimeout(expire, Math.max(0, until - Date.now()));
    return () => clearTimeout(timer);
  }, [until]);

  return (
    <div className="notification">
      <Link href={`/w/${address}`} onClick={() => dismiss(popup)} prefetch={false}>
        <span className="address">{shortAddress(address)}</span>
        <small>{count === 1 ? "New fill" : `Latest of ${count} fills`}</small>
        <TradeLine fill={fill} />
      </Link>
      <button aria-label={`Dismiss fills for ${shortAddress(address)}`} onClick={() => dismiss(popup)}>×</button>
    </div>
  );
}
