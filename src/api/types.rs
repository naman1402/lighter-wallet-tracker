use std::mem;

use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize};

use crate::core::{AccountTrade, FillPnl, Portfolio, Side, Totals};
use crate::data::lighter::{Account, AccountAll, Asset, PositionFunding, Resolution, UserStats};
use crate::tracker::{Coverage, Wallet};

#[derive(Debug, Deserialize)]
pub(super) struct LimitQuery {
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub(super) struct TradesQuery {
    pub limit: Option<usize>,
    /// The last row the client holds. Newest fills when left out.
    #[serde(default, deserialize_with = "row_key")]
    pub before: Option<(i64, i64, Side)>,
}

/// Reads `trade_id:account_index:side`.
fn row_key<'de, D: Deserializer<'de>>(value: D) -> Result<Option<(i64, i64, Side)>, D::Error> {
    let value = String::deserialize(value)?;
    let parse = || {
        let (trade_id, rest) = value.split_once(':')?;
        let (account, side) = rest.split_once(':')?;
        let side = match side {
            "buy" => Side::Buy,
            "sell" => Side::Sell,
            _ => return None,
        };
        Some((trade_id.parse().ok()?, account.parse().ok()?, side))
    };
    let key = parse().ok_or_else(|| D::Error::custom("expected trade_id:account_index:side"))?;
    Ok(Some(key))
}

#[derive(Debug, Deserialize)]
pub(super) struct PnlQuery {
    /// Unix seconds.
    pub start: i64,
    /// Unix seconds. Now when left out.
    pub end: Option<i64>,
    /// Daily when left out.
    pub resolution: Option<Resolution>,
}

/// A tracked or previewed wallet without its fill and funding histories.
#[derive(Debug, Serialize)]
pub(super) struct WalletView {
    address: String,
    /// False until Lighter has returned the account list.
    resolved: bool,
    error: Option<String>,
    omitted: Vec<i64>,
    totals: Totals,
    assets: Vec<Asset>,
    accounts: Vec<AccountView>,
}

#[derive(Debug, Serialize)]
struct AccountView {
    /// Open positions and nonzero balances only.
    account: Account,
    stats: Option<UserStats>,
    live: bool,
    stats_live: bool,
    trades: Coverage,
    funding: Coverage,
}

impl From<Wallet> for WalletView {
    fn from(mut wallet: Wallet) -> Self {
        let accounts = wallet.accounts.iter_mut();
        let portfolio = Portfolio::new(accounts.map(|a| mem::take(&mut a.account)).collect());
        let accounts = portfolio.accounts.into_iter().zip(wallet.accounts);
        Self {
            address: wallet.address,
            resolved: wallet.resolved,
            error: wallet.error,
            omitted: wallet.omitted,
            totals: portfolio.totals,
            assets: portfolio.assets,
            accounts: accounts
                .map(|(account, tracked)| AccountView {
                    account,
                    stats: tracked.stats,
                    live: tracked.live,
                    stats_live: tracked.stats_live,
                    trades: tracked.trades.coverage,
                    funding: tracked.funding.coverage,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct TradesView {
    pub trades: Vec<AccountTrade>,
    pub realized_pnl: FillPnl,
    /// The tracker still holds fills older than the last row.
    pub has_older: bool,
    /// False while any account's fills may have a hole, or are still syncing. It vouches for
    /// what each account holds, so the limits of [`merge_trades`](crate::core::merge_trades) apply.
    pub continuous: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct FundingView<'a> {
    /// Newest first.
    pub payments: Vec<AccountFunding<'a>>,
    /// As for trades.
    pub continuous: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct AccountFunding<'a> {
    pub account_index: i64,
    pub payment: &'a PositionFunding,
}

/// One WebSocket message.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(super) enum Frame<'a> {
    /// Replaces the wallet the client holds. Carries no fills or funding, so the client fetches them.
    Snapshot {
        wallet: &'a WalletView,
    },
    Account {
        data: &'a AccountAll,
    },
    Stats {
        account: i64,
        stats: &'a UserStats,
    },
}
