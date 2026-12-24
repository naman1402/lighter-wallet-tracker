"use client";

import { useEffect, useState } from "react";
import type { Link } from "../hooks/use-live.tsx";
import { useWallet } from "../hooks/use-wallet.ts";
import { messageOf, request } from "../lib/api.ts";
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
  const { link, wallet, fills, funding, counts, changed, resyncs, volumes, flashes, error, updatedAt } = useWallet(address);
  const [selected, setSelected] = useState<number | null>(null);
  const [preview, setPreview] = useState<Wallet | null>(null);
  const [previewError, setPreviewError] = useState("");
  const untracked = !wallet && link === "untracked";

  useEffect(() => {
    if (!untracked) return;
    const abort = new AbortController();
    request<Wallet>(`/wallets/${address}/preview`, { signal: abort.signal })
      .then(setPreview)
      .catch((cause) => { if (!abort.signal.aborted) setPreviewError(messageOf(cause)); });
    return () => abort.abort();
  }, [address, untracked]);

  const snapshot = wallet ?? (untracked ? preview : null);
  if (!snapshot) {
    return (
      <section className="home">
        <h1 className="address">{shortAddress(address)}</h1>
        {previewError && untracked ? (
          <Untracked address={address}>Could not load preview. {previewError}</Untracked>
        ) : (
          <p role="status">{error ? `${error} Retrying.` : "Loading wallet"}</p>
        )}
      </section>
    );
  }

  const all = snapshot.accounts;
  const account = all.find((a) => a.account.account_index === selected);
  const shown = account ? [account] : all;
  const index = account?.account.account_index ?? null;
  const ids = [...all.map((a) => a.account.account_index), ...snapshot.omitted].sort((a, b) => a - b);
  const scope = ids.join(",");
  const live = { equity: new Map(all.map((a) => [a.account.account_index, a.account.total_asset_value])), changed, resyncs, ...volumes };
  const chart = <PnlPanel key={scope} scope={scope} address={address} account={index} requests={ids.length} tracked={link !== "untracked"} live={live} />;

  return (
    <>
      <header className="wallet-head">
        <h1 className="address" title={address}>{shortAddress(address)}</h1>
        <CopyButton text={address} />
        {untracked ? (
          <span className="preview-label">Preview · <TrackButton address={address}>Track</TrackButton></span>
        ) : <Status link={link} wallet={snapshot} />}
      </header>
      <div className="notices">
        {wallet && link === "untracked" && (
          <Untracked address={address}>
            The tracker stopped following this wallet, either by removal or a restart. These are the last known figures.
          </Untracked>
        )}
        {link === "reconnecting" && (
          <Notice>{error} Retrying. Last update {updatedAt ? clock(updatedAt) : "unknown"}.</Notice>
        )}
        {snapshot.error && <Notice>Lighter: {snapshot.error}. The tracker retries by itself.</Notice>}
        {snapshot.omitted.length > 0 && (
          <Notice>
            Tracker limit reached. Wallet PnL includes all accounts. Live data and balances exclude{" "}
            {snapshot.omitted.map((id) => `#${id}`).join(", ")}.
          </Notice>
        )}
      </div>
      {snapshot.resolved && all.length > 0 ? (
        <div className="wallet" data-stale={!untracked && link !== "live"}>
          <Summary accounts={shown} />
          {untracked ? (
            <p className="pnl preview-info">Current portfolio snapshot. Track this wallet for live updates, PnL charts, fills and funding.</p>
          ) : chart}
          <div className="rail">
            <Accounts preview={untracked} accounts={all} selected={index} onSelect={setSelected} />
            <Exposure accounts={shown} />
            <Assets accounts={shown} />
          </div>
          <Activity key={String(link === "untracked")} preview={untracked} accounts={shown} all={all} fills={fills} funding={funding} counts={counts} flashes={flashes} />
        </div>
      ) : snapshot.omitted.length ? chart : (
        <p className="blank" role="status">
          {snapshot.resolved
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
  const total = wallet.accounts.length + wallet.omitted.length;
  const status =
    link === "connecting" ? ["warn", "Connecting"]
    : link === "reconnecting" ? ["warn", "Reconnecting"]
    : link === "untracked" ? ["off", "Not tracked"]
    : !wallet.resolved ? ["warn", "Finding accounts"]
    : !total ? ["off", "No accounts"]
    : streaming < total ? ["warn", `${streaming} of ${total} accounts live`]
    : null;
  if (!status) return null;
  const [tone, text] = status;
  return <span className="status" data-tone={tone} role="status">{text}</span>;
}

function Notice({ children }: { children: React.ReactNode }) {
  return <p className="notice" data-tone="warn" role="status">{children}</p>;
}

function Untracked(props: { address: string; children: React.ReactNode }) {
  return (
    <p className="notice" data-tone="warn">
      {props.children} <TrackButton address={props.address}>Track it</TrackButton>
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
