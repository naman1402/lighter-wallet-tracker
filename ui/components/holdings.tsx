import { sign } from "../lib/decimal.ts";
import { compactUsd, quantity, signedCompactUsd, usd } from "../lib/format.ts";
import type { TrackedAccount } from "../lib/types.ts";
import { assetsOf, marketsOf, totalsOf } from "../lib/wallet.ts";
import { Signed } from "./ui.tsx";

const MARKETS_SHOWN = 6;

export const accountName = ({ account }: TrackedAccount) =>
  `${account.account_type === 0 ? "Main" : "Sub"} #${account.account_index}`;

/** Lists the accounts and picks the one everything else shows. */
export function Accounts(props: {
  preview: boolean;
  accounts: TrackedAccount[];
  selected: number | null;
  onSelect: (account: number | null) => void;
}) {
  const rows = props.accounts.map((tracked) => ({
    id: tracked.account.account_index as number | null,
    name: accountName(tracked),
    live: tracked.live && tracked.stats_live,
    unified: tracked.account.account_trading_mode === 1,
    totals: totalsOf([tracked.account]),
  }));
  if (rows.length > 1) {
    const accounts = props.accounts.map((a) => a.account);
    rows.unshift({
      id: null,
      name: `All ${rows.length} accounts`,
      live: rows.every((r) => r.live),
      unified: false,
      totals: totalsOf(accounts),
    });
  }
  return (
    <section>
      <h2>Accounts</h2>
      <ul className="accounts">
        {rows.map((row) => {
          const content = (
            <>
              {props.preview ? <span /> : <span className="dot" data-tone={row.live ? "live" : "warn"} />}
              <span>
                {row.name}
                <small>{[!props.preview && !row.live && "last known", row.unified && "unified margin"].filter(Boolean).join(", ")}</small>
              </span>
              <span className="num">
                {usd(row.totals.equity)}
                <small><Signed value={row.totals.unrealized} /></small>
              </span>
            </>
          );
          return (
            <li key={row.id}>
              {rows.length === 1 ? (
                <div>{content}</div>
              ) : (
                <button aria-pressed={props.selected === row.id} onClick={() => props.onSelect(row.id)}>{content}</button>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

/** Long against short, then the net exposure of the largest markets. */
export function Exposure({ accounts }: { accounts: TrackedAccount[] }) {
  const held = accounts.map((a) => a.account);
  const { long, short, net } = totalsOf(held);
  const markets = marketsOf(held);
  const largest = Math.abs(Number(markets[0]?.net ?? 0)) || 1;
  return (
    <section>
      <h2>Exposure {markets.length > 0 && <span>net {signedCompactUsd(net)}</span>}</h2>
      {markets.length === 0 ? (
        <p className="empty">No open positions</p>
      ) : (
        <>
          <div className="split" aria-hidden="true">
            {sign(long) !== 0 && <i className="long" style={{ flexGrow: Number(long) }} />}
            {sign(short) !== 0 && <i className="short" style={{ flexGrow: -Number(short) }} />}
          </div>
          <p className="split-legend">
            <span className="num" title={long}><b className="long" /> Long {compactUsd(long)}</span>
            <span className="num" title={short}><b className="short" /> Short {compactUsd(short.replace("-", ""))}</span>
          </p>
          <ul className="markets">
            {markets.slice(0, MARKETS_SHOWN).map(({ symbol, net }) => (
              <li key={symbol} title={`${symbol} net ${net} USD`}>
                <span>{symbol}</span>
                <span className="bar" aria-hidden="true">
                  <i className={sign(net) < 0 ? "short" : "long"} style={{ width: `${(Math.abs(Number(net)) / largest) * 50}%` }} />
                </span>
                <span className="num">{signedCompactUsd(net)}</span>
              </li>
            ))}
          </ul>
          {markets.length > MARKETS_SHOWN && <p className="empty">{markets.length - MARKETS_SHOWN} smaller markets under Positions</p>}
        </>
      )}
    </section>
  );
}

export function Assets({ accounts }: { accounts: TrackedAccount[] }) {
  const assets = assetsOf(accounts.map((a) => a.account));
  return (
    <section>
      <h2>Balances <span>no USD price from Lighter</span></h2>
      {assets.length === 0 && <p className="empty">No balances</p>}
      <ul className="assets">
        {assets.map((asset) => (
          <li key={asset.asset_id}>
            <span>{asset.symbol}</span>
            <span className="num" title={asset.balance}>
              {quantity(asset.balance)}
              {sign(asset.locked_balance) !== 0 && <small>{quantity(asset.locked_balance)} in orders</small>}
              {sign(asset.margin_balance) !== 0 && <small>{quantity(asset.margin_balance)} as margin</small>}
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}
