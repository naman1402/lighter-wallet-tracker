"use client";

import { useSearchParams } from "next/navigation";
import { useEffect, useState } from "react";
import type { Recent, RecentFills } from "../hooks/use-wallet.ts";
import { messageOf } from "../lib/api.ts";
import { sign, sum } from "../lib/decimal.ts";
import { dateTime, derivedPrice, fineUsd, multiple, quantity, rate, signedPercent, usd } from "../lib/format.ts";
import type { Coverage, Fill, Payment, Position, TrackedAccount } from "../lib/types.ts";
import { directionOf, fillKey, groupFills, realizedOf, summaryOf, worstCoverage } from "../lib/wallet.ts";
import { accountName } from "./holdings.tsx";
import { Select, Signed } from "./ui.tsx";

const COVERAGE: Record<Coverage, string> = {
  continuous: "",
  syncing: "Older history is still loading.",
  gap: "Some rows may be missing after an interruption. The tracker keeps retrying.",
};

type Props = {
  preview: boolean;
  /** The accounts on show. */
  accounts: TrackedAccount[];
  all: TrackedAccount[];
  fills: RecentFills;
  funding: Recent<Payment>;
  counts: Map<number, number>;
  flashes: Map<string, number>;
};

export function Activity({ preview, accounts, all, fills, funding, counts, flashes }: Props) {
  const [tab, setTab] = useState<"positions" | "fills" | "funding">("positions");
  // Fills counted before this mount are not news.
  const [read, setRead] = useState(counts);
  // The live feed and the popups link here with ?tab=fills.
  const wanted = useSearchParams().get("tab") === "fills" && !preview;
  useEffect(() => {
    if (wanted) setTab("fills");
  }, [wanted]);
  const [market, setMarket] = useState("");
  const [side, setSide] = useState("");
  const [kind, setKind] = useState("");
  const [grouped, setGrouped] = useState(true);

  const ids = new Set(accounts.map((a) => a.account.account_index));
  const unread = [...ids].reduce((n, id) => n + (counts.get(id) ?? 0) - (read.get(id) ?? 0), 0);
  const shown = [...ids].join();
  // Fills arriving while the tab is open are read, for the accounts on show.
  useEffect(() => {
    if (tab !== "fills") return;
    setRead((held) => new Map([...held, ...shown.split(",").map((id) => [+id, counts.get(+id) ?? 0] as const)]));
  }, [tab, counts, shown]);
  const names = new Map(all.map((a) => [a.account.account_index, accountName(a)]));
  // Funding rows only carry the market ID.
  const symbols = new Map([
    ...(fills.rows ?? []).map(({ trade }) => [trade.market_id, trade.market_symbol] as const),
    ...all.flatMap((a) => a.account.positions.map((p) => [p.market_id, p.symbol] as const)),
  ]);
  const symbolOf = (id: number) => symbols.get(id) ?? `Market ${id}`;

  const positions = accounts
    .flatMap(({ account }) => account.positions.map((position) => ({ account: account.account_index, position })))
    .sort((a, b) => Number(b.position.position_value) - Number(a.position.position_value));
  const ownFills = (fills.rows ?? []).filter((fill) => ids.has(fill.account_index));
  const ownFunding = (funding.rows ?? []).filter((payment) => ids.has(payment.account_index));

  const inTab =
    tab === "positions" ? positions.map((p) => p.position.symbol)
    : tab === "fills" ? ownFills.map((f) => f.trade.market_symbol)
    : ownFunding.map((p) => symbolOf(p.payment.market_id));
  const markets = [...new Set(market ? [...inTab, market] : inTab)].sort();
  const isMarket = (symbol: string) => !market || symbol === market;

  const fillCoverage = worstCoverage(accounts.map((a) => a.trades));
  const fundingCoverage = worstCoverage(accounts.map((a) => a.funding));
  // Until a history has loaded, no rows means unknown.
  const countOf = (rows: unknown[], coverage: Coverage) => (rows.length || coverage !== "syncing" ? rows.length : null);
  const tabs = [
    ["positions", "Positions", positions.length],
    ["fills", "Fills", fills.rows && countOf(ownFills, fillCoverage)],
    ["funding", "Funding", funding.rows && countOf(ownFunding, fundingCoverage)],
  ] as const;
  const shownNames = accounts.length > 1 ? names : null;

  return (
    <section className="activity">
      <div className="toolbar">
        <div className="tabs">
          {tabs.slice(0, preview ? 1 : tabs.length).map(([id, label, count]) => (
            <button key={id} aria-pressed={tab === id} onClick={() => {
              // The badge promises new fills, so no filter may hide them.
              if (id === "fills" && unread > 0) { setMarket(""); setKind(""); }
              setTab(id);
              setSide("");
            }}>
              {label} {id === "fills" && tab !== "fills" && unread > 0
                ? <span className="unread">+{unread} new</span>
                : <span>{count}</span>}
            </button>
          ))}
        </div>
        <div className="filters">
          {tab === "fills" && (
            <>
              <label><input type="checkbox" checked={grouped} onChange={(e) => setGrouped(e.target.checked)} /> Group by order</label>
              <Select label="Market type" value={kind} onChange={setKind} options={[["", "Perp and spot"], ["perps", "Perp"], ["spot", "Spot"]]} />
            </>
          )}
          <Select
            label="Side"
            value={side}
            onChange={setSide}
            options={tab === "fills" ? [["", "Both sides"], ["buy", "Buy"], ["sell", "Sell"]] : [["", "Both sides"], ["long", "Long"], ["short", "Short"]]}
          />
          <Select label="Market" value={market} onChange={setMarket} options={[["", "All markets"], ...markets.map((m) => [m, m] as const)]} />
        </div>
      </div>
      {tab === "positions" && (
        <Positions
          flashes={flashes}
          names={shownNames}
          held={positions.length}
          rows={positions.filter(({ position: p }) => isMarket(p.symbol) && (!side || sideOf(p) === side))}
        />
      )}
      {tab === "fills" && (
        <Fills
          flashes={flashes}
          names={shownNames}
          recent={fills}
          grouped={grouped}
          coverage={fillCoverage}
          rows={ownFills.filter((f) => isMarket(f.trade.market_symbol) && (!side || f.side === side) && (!kind || f.trade.market_kind === kind))}
        />
      )}
      {tab === "funding" && (
        <Funding
          names={shownNames}
          recent={funding}
          symbolOf={symbolOf}
          coverage={fundingCoverage}
          rows={ownFunding.filter(({ payment: p }) => isMarket(symbolOf(p.market_id)) && (!side || p.position_side === side))}
        />
      )}
    </section>
  );
}

/** Account names by index, or null when one account makes the column pointless. */
type Names = Map<number, string> | null;

const sideOf = (position: Position) => (position.sign < 0 ? "short" : "long");

function Positions({ rows, held, names, flashes }: { flashes: Map<string, number>; rows: { account: number; position: Position }[]; held: number; names: Names }) {
  if (!rows.length) return <p className="blank">{held ? "No position matches the filters" : "No open positions"}</p>;
  return (
    <div className="scroll">
      <table>
        <thead>
          <tr>
            <th>Market</th><th className="text">Side</th><th>Size</th><th>Value</th><th>Entry</th><th>Mark</th><th>Liquidation</th>
            <th>Unrealized PnL</th><th>Margin</th>{names && <th>Account</th>}
          </tr>
        </thead>
        <tbody>
          {rows.map(({ account, position: p }) => {
            const key = `${account}-${p.market_id}`;
            const flash = flashes.get(key);
            const cost = Number(p.avg_entry_price) * Number(p.position);
            return (
              <tr key={`${key}-${flash}`} className={flash ? "flash" : undefined}>
                <td>{p.symbol}</td>
                <td className="text"><Side side={sideOf(p)} /></td>
                <td>{quantity(p.position)}</td>
                <td title={p.position_value}>{usd(p.position_value)}</td>
                <td>{quantity(p.avg_entry_price)}</td>
                <td title="Position value over size">{derivedPrice(Number(p.position_value) / Number(p.position))}</td>
                <td title={p.liquidation_price}>{sign(p.liquidation_price) ? derivedPrice(p.liquidation_price) : "–"}</td>
                <td>
                  <Signed value={p.unrealized_pnl} />{" "}
                  <small title="Of the entry value">{cost > 0 && signedPercent(Number(p.unrealized_pnl) / cost)}</small>
                </td>
                <td>
                  {p.margin_mode === 1 ? "Isolated" : "Cross"}{" "}
                  <small title="Leverage setting">{sign(p.initial_margin_fraction) > 0 && `${multiple(100 / Number(p.initial_margin_fraction))}×`}</small>
                </td>
                {names && <td>{names.get(account)}</td>}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

const KINDS = { trade: null, liquidation: "Liquidation", deleverage: "Deleveraged", "market-settlement": "Settlement", other: "Other" };

function Fills(props: { flashes: Map<string, number>; rows: Fill[]; recent: RecentFills; grouped: boolean; coverage: Coverage; names: Names }) {
  const { rows, recent, coverage, names } = props;
  const realized = realizedOf(rows);
  return (
    <>
      {rows.length > 0 && (
        <p className="foot">
          <span title="Excludes funding. Not the wallet's lifetime realized PnL.">
            Realized on {rows.length === 1 ? "this fill" : `these ${rows.length} fills`}{" "}
            {realized.confirmed === null ? "unknown" : <Signed value={realized.confirmed} />}
            {realized.pending > 0 && `, ${realized.pending} pending`}
          </span>
          <span>From the newest {recent.rows?.length} across the wallet. {COVERAGE[coverage]}</span>
        </p>
      )}
      <Rows recent={recent} coverage={coverage} count={rows.length} noun="fills">
        <thead>
          <tr>
            <th>Market</th><th className="text">Direction</th><th>Size</th><th>Price</th><th>Value</th><th>Realized PnL</th>
            <th>Role</th>{names && <th>Account</th>}<th>Time</th>
          </tr>
        </thead>
        <tbody>
          {(props.grouped ? groupFills(rows) : rows.map((fill) => [fill])).map((fills) => {
            const newest = fills[0]!;
            const flash = fills.reduce((at, f) => Math.max(at, props.flashes.get(fillKey(f)) ?? 0), 0);
            const { trade, side, account_index } = newest;
            const { size, price, value, role, confirmed, pending } = summaryOf(fills);
            const onePrice = fills.every((f) => f.trade.price === trade.price);
            return (
              <tr key={`${fillKey(newest)}-${flash}`} className={flash ? "flash" : undefined}>
                <td>{trade.market_symbol} <small>{trade.market_kind === "spot" ? "Spot" : "Perp"}</small></td>
                <td className="text">
                  <Side side={side} label={directionOf(newest)} />
                  {KINDS[trade.type] && <em>{KINDS[trade.type]}</em>}{" "}
                  {fills.length > 1 && <small title={`${fills.length} fills of one order`}>×{fills.length}</small>}
                </td>
                <td>{quantity(size)}</td>
                <td title={onePrice ? undefined : `Average price ${quantity(String(price))}`}>{onePrice ? quantity(trade.price) : derivedPrice(price)}</td>
                <td title={value}>{usd(value)}</td>
                <td>
                  {confirmed !== null && <Signed value={confirmed} />}{" "}
                  {pending > 0 && (
                    <span className="pending" title="Lighter has not reported it yet">{confirmed === null ? "Pending" : `${pending} pending`}</span>
                  )}
                </td>
                <td>{role}</td>
                {names && <td>{names.get(account_index)}</td>}
                <td><time dateTime={new Date(trade.timestamp).toISOString()}>{dateTime(trade.timestamp)}</time></td>
              </tr>
            );
          })}
        </tbody>
      </Rows>
      {recent.hasOlder ? <LoadOlder load={recent.loadOlder} /> : !!recent.rows?.length && (
        <p className="foot">
          No older fills in memory. The tracker starts from the newest 100 fills per account and keeps only the latest 500.
        </p>
      )}
    </>
  );
}

function LoadOlder({ load }: { load: () => Promise<void> }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const click = async () => {
    setBusy(true);
    setError(null);
    try {
      await load();
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setBusy(false);
    }
  };
  return (
    <p className="foot">
      {error && <span role="alert">Could not load older fills. {error}</span>}
      <button className="link" disabled={busy} onClick={click}>{busy ? "Loading" : error ? "Try again" : "Load older"}</button>
    </p>
  );
}

function Funding(props: {
  rows: Payment[];
  recent: Recent<Payment>;
  coverage: Coverage;
  names: Names;
  symbolOf: (market: number) => string;
}) {
  const { rows, recent, names } = props;
  return (
    <>
      {rows.length > 0 && (
        <p className="foot">
          <span>
            {rows.length === 1 ? "This payment" : `These ${rows.length} payments`}{" "}
            <Signed value={sum(rows.map((r) => r.payment.change))} format={fineUsd} />
          </span>
          <span>From the newest {recent.rows?.length} across the wallet. {COVERAGE[props.coverage]}</span>
        </p>
      )}
      <Rows recent={recent} coverage={props.coverage} count={rows.length} noun="funding payments">
        <thead>
          <tr>
            <th>Market</th><th className="text">Side</th><th>Position size</th><th>Rate</th><th>Payment</th>{names && <th>Account</th>}<th>Time</th>
          </tr>
        </thead>
        <tbody>
          {rows.map(({ account_index, payment: p }) => (
            <tr key={`${p.funding_id}-${account_index}`}>
              <td>{props.symbolOf(p.market_id)}</td>
              <td className="text"><Side side={p.position_side} /></td>
              <td>{quantity(p.position_size)}</td>
              <td>{rate(p.rate)}</td>
              <td><Signed value={p.change} format={fineUsd} /></td>
              {names && <td>{names.get(account_index)}</td>}
              <td><time dateTime={new Date(p.timestamp * 1000).toISOString()}>{dateTime(p.timestamp * 1000)}</time></td>
            </tr>
          ))}
        </tbody>
      </Rows>
    </>
  );
}

/** The table, or why there is none. Rows held from before a failed refresh stay. */
function Rows(props: { recent: Recent<unknown>; coverage: Coverage; count: number; noun: string; children: React.ReactNode }) {
  const { rows, error } = props.recent;
  return (
    <>
      {error && <p className="notice" data-tone="warn" role="status">Could not refresh the {props.noun}: {error}</p>}
      {props.count > 0 ? (
        <div className="scroll"><table>{props.children}</table></div>
      ) : (
        <p className="blank">
          {!rows ? !error && "Loading" : rows.length ? `None of the newest ${rows.length} ${props.noun} match` : `No ${props.noun} yet.`}{" "}
          {rows && COVERAGE[props.coverage]}
        </p>
      )}
    </>
  );
}

function Side({ side, label = side }: { side: string; label?: string }) {
  return <span className={side === "buy" || side === "long" ? "side up" : side === "other" ? "side" : "side down"}>{label}</span>;
}
