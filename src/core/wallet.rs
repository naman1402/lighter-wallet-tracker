use std::cmp::Reverse;
use std::collections::BTreeMap;

use rust_decimal::Decimal;

use super::{normalize_address, trading_accounts};
use crate::data::lighter::{self, Account, Asset, Client, MarketKind, Position, Trade};

/// Lighter serves 100 fills per page, so one page per account always covers the newest 100.
pub const MAX_RECENT_TRADES: usize = 100;

/// Why a wallet query failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The address is not `0x` followed by 40 hex digits. Nothing was requested.
    #[error("expected 0x followed by 40 hex digits")]
    InvalidAddress,
    /// Lighter could not be reached or refused the request.
    #[error(transparent)]
    Lighter(#[from] lighter::Error),
}

/// USDC totals of one account or a whole wallet.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct Totals {
    /// Lighter's total asset value. Never add spot margin a second time.
    pub perp_equity: Decimal,
    /// Cross collateral as reported by the REST account.
    pub collateral: Decimal,
    /// USDC free to open positions or withdraw.
    pub available_balance: Decimal,
    /// Unrealized PnL of the open perp positions.
    pub unrealized_pnl: Decimal,
    /// Value of the long positions. Zero or positive.
    pub long_exposure: Decimal,
    /// Negative, so `long_exposure + short_exposure` is the net exposure.
    pub short_exposure: Decimal,
}

impl Totals {
    /// Adds up the given accounts. Pass one account for its own figures.
    pub fn of<'a>(accounts: impl IntoIterator<Item = &'a Account>) -> Self {
        let mut totals = Self::default();
        for account in accounts {
            totals.perp_equity += account.total_asset_value;
            totals.collateral += account.collateral;
            totals.available_balance += account.available_balance;
            for position in &account.positions {
                let exposure = exposure(position);
                totals.unrealized_pnl += position.unrealized_pnl;
                totals.long_exposure += exposure.max(Decimal::ZERO);
                totals.short_exposure += exposure.min(Decimal::ZERO);
            }
        }
        totals
    }
}

/// Position value in USDC, negative for a short.
pub fn exposure(position: &Position) -> Decimal {
    position.position_value * Decimal::from(position.sign)
}

/// What a wallet holds now, combined and by account.
#[derive(Debug, Clone)]
pub struct Portfolio {
    /// Main account and subaccounts with only open positions and nonzero assets.
    /// `Totals::of([account])` gives the figures of a single one.
    pub accounts: Vec<Account>,
    /// Sum over `accounts`.
    pub totals: Totals,
    /// Balances added up by asset ID. `margin_mode` is a setting of each account, so it is empty here.
    pub assets: Vec<Asset>,
}

impl Portfolio {
    /// Combines the accounts of one wallet, dropping closed positions and empty balances.
    /// Also the way to view accounts held by the tracker.
    pub fn new(mut accounts: Vec<Account>) -> Self {
        let mut assets = BTreeMap::new();
        for account in &mut accounts {
            account.positions.retain(|p| !p.position.is_zero());
            account.assets.retain(|a| {
                !a.balance.is_zero() || !a.locked_balance.is_zero() || !a.margin_balance.is_zero()
            });
            for asset in &account.assets {
                let sum = assets.entry(asset.asset_id).or_insert_with(|| Asset {
                    asset_id: asset.asset_id,
                    symbol: asset.symbol.clone(),
                    ..Asset::default()
                });
                sum.balance += asset.balance;
                sum.locked_balance += asset.locked_balance;
                sum.margin_balance += asset.margin_balance;
            }
        }
        Self {
            totals: Totals::of(&accounts),
            assets: assets.into_values().collect(),
            accounts,
        }
    }

    /// Every open position with the index of the account holding it.
    pub fn positions(&self) -> impl Iterator<Item = (i64, &Position)> {
        self.accounts
            .iter()
            .flat_map(|a| a.positions.iter().map(|p| (a.account_index, p)))
    }
}

/// Looks up the wallet of an Ethereum address. No `accounts` means it has none on Lighter.
pub async fn portfolio(client: &Client, address: &str) -> Result<Portfolio, Error> {
    let address = normalize_address(address).ok_or(Error::InvalidAddress)?;
    Ok(Portfolio::new(trading_accounts(client, &address).await?))
}

/// Which side of a fill the account took.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    /// The account was the bid.
    Buy,
    /// The account was the ask.
    Sell,
}

impl Side {
    fn reported_pnl(self, trade: &Trade) -> Option<Decimal> {
        match self {
            Self::Buy => trade.bid_account_pnl,
            Self::Sell => trade.ask_account_pnl,
        }
    }
}

/// What a perp fill did to the account's position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PositionAction {
    /// From no position to one.
    Open,
    /// Added to the position.
    Increase,
    /// Cut the position without closing it.
    Reduce,
    /// Brought the position to zero.
    Close,
    /// Closed the position and opened the opposite one.
    Flip,
}

/// One account's side of a fill. A trade inside the wallet yields one per side.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AccountTrade {
    /// The account this row belongs to.
    pub account_index: i64,
    /// What that account did in the fill.
    pub side: Side,
    /// `None` for spot, or when Lighter did not report the prior position.
    pub action: Option<PositionAction>,
    /// USDC realized on this side of the fill, excluding funding. Unknown until
    /// Lighter reports it for a reduction, close, flip or spot sale.
    pub realized_pnl: Option<Decimal>,
    /// The record served for this account, whose realized PnL is on `side`.
    /// `kind` tells liquidations and deleveraging from regular fills.
    pub trade: Trade,
}

/// Realized PnL for exactly the returned fills, after merging and limiting.
#[derive(Debug, serde::Serialize)]
pub struct FillPnl {
    /// Sum in USDC for rows with known PnL. Absent if none are known.
    pub confirmed: Option<Decimal>,
    /// Rows excluded from the sum because their PnL is unknown.
    pub pending: usize,
}

impl FillPnl {
    /// Summarizes account sides without treating a missing amount as zero.
    pub fn of(rows: &[AccountTrade]) -> Self {
        let confirmed = rows
            .iter()
            .filter_map(|row| row.realized_pnl)
            .reduce(|a, b| a + b);
        let pending = rows.iter().filter(|row| row.realized_pnl.is_none()).count();
        Self { confirmed, pending }
    }
}

/// Newest fills across accounts, at most [`MAX_RECENT_TRADES`]. Costs one request per account.
/// Reads one page each, so a page Lighter cut short can hide a newer fill of that account.
/// For older fills, page each account with [`Client::trades`] and use [`merge_trades`].
pub async fn recent_trades(
    client: &Client,
    accounts: &[i64],
    limit: usize,
) -> Result<Vec<AccountTrade>, lighter::Error> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut fills = Vec::with_capacity(accounts.len());
    for &account in accounts {
        fills.push((account, client.trades(account, None).await?.items));
    }
    Ok(merge_trades(
        fills.iter().map(|(id, trades)| (*id, trades)),
        None,
        limit.min(MAX_RECENT_TRADES),
    ))
}

/// Merges perp and spot fills by account index, newest first and without repeats.
/// Histories of unequal depth leave the older end of the result incomplete.
///
/// Rows run by falling trade ID, then account index, then side. Those three identify a row, so
/// passing the last one held as `before` continues right after it, even inside a shared trade.
pub fn merge_trades<'a>(
    fills: impl IntoIterator<Item = (i64, impl IntoIterator<Item = &'a Trade>)>,
    before: Option<(i64, i64, Side)>,
    limit: usize,
) -> Vec<AccountTrade> {
    let mut merged = Vec::new();
    for (account, trades) in fills {
        for trade in trades {
            if !is_trading_fill(account, trade) {
                continue;
            }
            if trade.bid_account_id == account {
                merged.push((trade, account, Side::Buy));
            }
            if trade.ask_account_id == account {
                merged.push((trade, account, Side::Sell));
            }
        }
    }
    let key =
        |&(trade, account, side): &(&Trade, i64, Side)| (Reverse(trade.trade_id), account, side);
    if let Some((trade_id, account, side)) = before {
        merged.retain(|row| key(row) > (Reverse(trade_id), account, side));
    }
    // Of two copies of a fill, the REST one with realized PnL comes first and is the one kept.
    merged.sort_by_key(|row| (key(row), row.2.reported_pnl(row.0).is_none()));
    merged.dedup_by_key(|row| key(row));
    merged
        .into_iter()
        .take(limit)
        .map(|(trade, account_index, side)| {
            let action = position_action(trade, side);
            let adds = matches!(
                action,
                Some(PositionAction::Open | PositionAction::Increase)
            ) || (trade.market_kind == MarketKind::Spot && side == Side::Buy);
            AccountTrade {
                account_index,
                side,
                action,
                realized_pnl: side.reported_pnl(trade).or(adds.then_some(Decimal::ZERO)),
                trade: trade.clone(),
            }
        })
        .collect()
}

pub(crate) fn is_trading_fill(account: i64, fill: &Trade) -> bool {
    matches!(fill.market_kind, MarketKind::Perps | MarketKind::Spot)
        && [fill.ask_account_id, fill.bid_account_id].contains(&account)
}

fn position_action(trade: &Trade, side: Side) -> Option<PositionAction> {
    let is_taker = (side == Side::Buy) == trade.is_maker_ask;
    let (before, sign_changed) = if is_taker {
        (
            trade.taker_position_size_before,
            trade.taker_position_sign_changed,
        )
    } else {
        (
            trade.maker_position_size_before,
            trade.maker_position_sign_changed,
        )
    };
    // Opening always reports a sign change, so zero without one is a missing field.
    if trade.market_kind != MarketKind::Perps || (before.is_zero() && !sign_changed) {
        return None;
    }
    let is_long = before.is_sign_positive();
    Some(if before.is_zero() {
        PositionAction::Open
    } else if is_long == (side == Side::Buy) {
        PositionAction::Increase
    } else if trade.size < before.abs() {
        PositionAction::Reduce
    } else if trade.size == before.abs() {
        PositionAction::Close
    } else {
        PositionAction::Flip
    })
}
