//! Lighter payloads, shared by REST and WebSocket.
//!
//! Lighter omits fields that are zero or empty, so payload fields use defaults.
//! A response must still include its list, even when empty. `Option` marks values whose absence means unknown
//! or unchanged rather than zero.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer};

/// Lighter sends `null` for some empty collections, which `default` alone does not cover.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// One page of a cursor-paged list. Pass `next_cursor` back unchanged; `None` is the last page.
#[derive(Debug, Clone, Deserialize)]
pub struct Page<T> {
    #[serde(
        alias = "accounts",
        alias = "trades",
        alias = "position_fundings",
        alias = "pnl"
    )]
    pub items: Vec<T>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

/// Lighter's error body: `{"code": 21103, "message": "..."}`.
#[derive(Debug, Deserialize)]
pub(crate) struct ResultCode {
    pub code: i64,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Account {
    pub account_index: i64,
    pub l1_address: String,
    /// Observed: 0 main account, 1 subaccount.
    pub account_type: u8,
    /// 0 classic, 1 unified (spot balances back perp margin, so don't add both to equity).
    pub account_trading_mode: u8,
    pub status: u8,
    /// Cross collateral. Isolated collateral is in each position’s allocated margin.
    pub collateral: Decimal,
    pub available_balance: Decimal,
    pub total_asset_value: Decimal,
    pub cross_asset_value: Decimal,
    /// Includes markets traded before with zero size.
    pub positions: Vec<Position>,
    pub assets: Vec<Asset>,
    /// Unix microseconds.
    pub transaction_time: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Position {
    pub market_id: i64,
    pub symbol: String,
    /// 1 long, -1 short; `position` is the unsigned size.
    pub sign: i8,
    pub position: Decimal,
    pub avg_entry_price: Decimal,
    pub position_value: Decimal,
    pub unrealized_pnl: Decimal,
    pub realized_pnl: Decimal,
    pub liquidation_price: Decimal,
    pub total_funding_paid_out: Decimal,
    pub allocated_margin: Decimal,
    /// Percent, e.g. 5.00 is 20x max leverage.
    pub initial_margin_fraction: Decimal,
    pub margin_mode: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Asset {
    pub asset_id: i64,
    pub symbol: String,
    pub balance: Decimal,
    pub locked_balance: Decimal,
    pub margin_balance: Decimal,
    /// "enabled" or "disabled".
    pub margin_mode: String,
}

/// A fill. Both legs share `trade_id`; the account is the ask (seller) or bid (buyer).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Trade {
    pub trade_id: i64,
    pub tx_hash: String,
    #[serde(rename = "type")]
    pub kind: TradeType,
    pub market_id: i64,
    pub market_symbol: String,
    pub market_kind: MarketKind,
    pub size: Decimal,
    pub price: Decimal,
    pub usd_amount: Decimal,
    pub ask_id: u64,
    pub bid_id: u64,
    pub ask_account_id: i64,
    pub bid_account_id: i64,
    /// The ask was the maker, so the bid was the taker.
    pub is_maker_ask: bool,
    pub block_height: i64,
    /// Unix milliseconds.
    pub timestamp: i64,
    /// Unix microseconds.
    pub transaction_time: Option<i64>,
    /// Fee rates as sent; the integrator fees next to them are millionths (100 = 1 bp).
    pub taker_fee: i32,
    pub maker_fee: i32,
    pub taker_position_size_before: Decimal,
    pub taker_entry_quote_before: Decimal,
    pub taker_position_sign_changed: bool,
    pub maker_position_size_before: Decimal,
    pub maker_entry_quote_before: Decimal,
    pub maker_position_sign_changed: bool,
    /// Realized PnL of the queried account when it sold. REST only: the stream never sends
    /// it, so `None` on a streamed fill is unknown. REST leaves it out when nothing was realized.
    pub ask_account_pnl: Option<Decimal>,
    /// Realized PnL of the queried account when it bought back a short. REST only, as above.
    pub bid_account_pnl: Option<Decimal>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TradeType {
    Trade,
    Liquidation,
    Deleverage,
    MarketSettlement,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MarketKind {
    Perps,
    Spot,
    /// Binary options.
    Bo,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PositionFunding {
    /// Unix seconds.
    pub timestamp: i64,
    pub market_id: i64,
    pub funding_id: i64,
    /// Signed USDC for the account: negative means it paid.
    pub change: Decimal,
    pub rate: Decimal,
    pub position_size: Decimal,
    pub position_side: PositionSide,
    pub discount: Decimal,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PositionSide {
    Long,
    Short,
    #[default]
    #[serde(other)]
    Other,
}

/// One PnL chart point. PnL is cumulative, so take differences for a period.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PnlPoint {
    /// Unix seconds; the last point can be a partial, current one.
    pub timestamp: i64,
    pub trade_pnl: Decimal,
    pub trade_spot_pnl: Decimal,
    pub volume: Decimal,
}

/// `account_all` snapshot or delta. Map keys are market IDs, or asset IDs for `assets`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AccountAll {
    pub account: i64,
    /// On a delta, `None` means unchanged, never an empty portfolio.
    pub assets: Option<BTreeMap<i64, Asset>>,
    #[serde(deserialize_with = "null_as_default")]
    pub positions: BTreeMap<i64, Position>,
    #[serde(deserialize_with = "null_as_default")]
    pub trades: BTreeMap<i64, Vec<Trade>>,
    #[serde(deserialize_with = "null_as_default")]
    pub funding_histories: BTreeMap<i64, Vec<PositionFunding>>,
    /// Unix microseconds.
    pub transaction_time: Option<i64>,
}

/// `user_stats` collateral and margin figures.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct UserStats {
    /// Includes isolated margin, unlike `Account::collateral`.
    pub collateral: Decimal,
    pub cross_stats: Option<CrossStats>,
    pub portfolio_value: Decimal,
    pub leverage: Decimal,
    pub available_balance: Decimal,
    pub margin_usage: Decimal,
    pub buying_power: Decimal,
    pub account_trading_mode: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct CrossStats {
    pub collateral: Decimal,
    pub portfolio_value: Decimal,
}
