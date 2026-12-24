"use client";

import { useState } from "react";
import { type Link, useWallet } from "../hooks/use-wallet.ts";
import { sign } from "../lib/decimal.ts";
import { clock, multiple, shortAddress, usd } from "../lib/format.ts";
import type { TrackedAccount, Wallet } from "../lib/types.ts";
import { totalsOf } from "../lib/wallet.ts";
import { Accounts, Assets, Exposure } from "./holdings.tsx";
import { Activity } from "./activity.tsx";
import { PnlPanel } from "./pnl-panel.tsx";
import { TrackButton } from "./address-form.tsx";
import { Signed } from "./ui.tsx";

export function WalletView({ address }: { address: string }) {
  const { link, wallet, fills, funding, error, updatedAt, reconnect } = useWallet(address);
  const [selected, setSelected] = useState<number | null>(null);

  if (!wallet) {
    return (
      <section className="home">
        <h1 className="address">{shortAddress(address)}</h1>
        {link === "untracked" ? (
          <Untracked address={address} onTracked={reconnect}>The tracker does not follow this wallet.</Untracked>
        ) : (
          <p role="status">{error ? `${error} Retrying.` : "Loading wallet"}</p>
        )}
      </section>
    );
  }

  const all = wallet.accounts;
  const account = all.find((a) => a.account.account_index === selected);
  const shown = account ? [account] : all;
  const index = account?.account.account_index ?? null;
  const ids = [...all.map((a) => a.account.account_index), ...wallet.omitted].sort((a, b) => a - b);
  const scope = ids.join(",");
  const chart = <PnlPanel key={scope} scope={scope} address={address} account={index} requests={ids.length} />;

  return (
    <>
      <header className="wallet-head">
        <h1 className="address" title={address}>{shortAddress(address)}</h1>
        <CopyButton text={address} />
        <Status link={link} wallet={wallet} />
      </header>
      <div className="notices">
        {link === "untracked" && (
          <Untracked address={address} onTracked={reconnect}>
            The tracker stopped following this wallet, either by removal or a restart. These are the last known figures.
          </Untracked>
        )}
        {link === "reconnecting" && (
          <Notice>{error} Retrying. Last update {updatedAt ? clock(updatedAt) : "unknown"}.</Notice>
        )}
        {wallet.error && <Notice>Lighter: {wallet.error}. The tracker retries by itself.</Notice>}
        {wallet.omitted.length > 0 && (
          <Notice>
            Tracker limit reached. Wallet PnL includes all accounts. Live data and balances exclude{" "}
            {wallet.omitted.map((id) => `#${id}`).join(", ")}.
          </Notice>
        )}
      </div>
      {wallet.resolved && all.length > 0 ? (
        <div className="wallet" data-stale={link !== "live"}>
          <Summary accounts={shown} />
          {chart}
          <div className="rail">
            <Accounts accounts={all} selected={index} onSelect={setSelected} />
            <Exposure accounts={shown} />
            <Assets accounts={shown} />
          </div>
          <Activity accounts={shown} all={all} fills={fills} funding={funding} />
        </div>
      ) : wallet.omitted.length ? chart : (
        <p className="blank" role="status">
          {wallet.resolved
            ? "This address has no trading account on Lighter."
            : "Looking up accounts on Lighter…"}
        </p>
      )}
    </>
  );
}

function Summary({ accounts }: { accounts: TrackedAccount[] }) {
  const totals = totalsOf(accounts.map((a) => a.account));
  const gross = Number(totals.long) - Number(totals.short);
  const stats = accounts.length === 1 ? accounts[0]?.stats : null;
  return (
    <dl className="summary">
      <div className="lead">
        <dt title="Total asset value as Lighter reports it. Spot balances have no USD price here and are not added.">Perp equity</dt>
        <dd title={totals.equity}>{usd(totals.equity)}</dd>
      </div>
      <div>
        <dt>Unrealized PnL</dt>
        <dd><Signed value={totals.unrealized} /></dd>
      </div>
      <div>
        <dt>Available</dt>
        <dd title={totals.available}>{usd(totals.available)}</dd>
      </div>
      <div>
        <dt>Cross collateral</dt>
        <dd title={totals.collateral}>{usd(totals.collateral)}</dd>
      </div>
      <div>
        <dt title="Long plus short exposure over perp equity">Gross leverage</dt>
        <dd>{sign(totals.equity) > 0 ? `${multiple(gross / Number(totals.equity))}×` : "–"}</dd>
      </div>
      {stats && (
        <div>
          <dt>Margin usage</dt>
          <dd>{multiple(stats.margin_usage)}%</dd>
        </div>
      )}
    </dl>
  );
}

function Status({ link, wallet }: { link: Link; wallet: Wallet }) {
  const streaming = wallet.accounts.filter((a) => a.live && a.stats_live).length;
  const [tone, text] =
    link === "connecting" ? ["warn", "Connecting"]
    : link === "reconnecting" ? ["warn", "Reconnecting"]
    : link === "untracked" ? ["off", "Not tracked"]
    : !wallet.resolved ? ["warn", "Finding accounts"]
    : wallet.omitted.length > 0 ? ["warn", `${streaming} of ${wallet.accounts.length + wallet.omitted.length} accounts live`]
    : !wallet.accounts.length ? ["off", "No accounts"]
    : streaming < wallet.accounts.length ? ["warn", `${streaming} of ${wallet.accounts.length} accounts live`]
    : ["live", "Live"];
  return <span className="status" data-tone={tone} role="status">{text}</span>;
}

function Notice({ children }: { children: React.ReactNode }) {
  return <p className="notice" data-tone="warn" role="status">{children}</p>;
}

function Untracked(props: { address: string; onTracked: () => void; children: React.ReactNode }) {
  return (
    <p className="notice" data-tone="warn">
      {props.children} <TrackButton address={props.address} onTracked={props.onTracked}>Track it</TrackButton>
    </p>
  );
}

function CopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      window.prompt("Copy wallet address", text);
      return;
    }
    setCopied(true);
    setTimeout(() => setCopied(false), 1_500);
  };
  return <button className="copy" onClick={copy}>{copied ? "Copied" : "Copy address"}</button>;
}
