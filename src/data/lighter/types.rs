//! Lighter payloads, shared by REST and WebSocket.
//!
//! Lighter omits fields that are zero or empty, so payload fields use defaults.
//! A response must still include its list, even when empty. `Option` marks values whose absence means unknown
//! or unchanged rather than zero.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Lighter sends `null` for some empty collections, which `default` alone does not cover.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Order IDs exceed the 2^53 that JSON readers such as JavaScript keep exact.
fn as_string<S: Serializer>(id: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(id)
}

/// The six supported mainnet leaderboards.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct LeaderboardQuery {
    /// Rank by profit or trading volume.
    pub sort_by: Ranking,
    /// Period used by Lighter.
    pub time_window: Window,
}

/// Leaderboard ordering, highest first.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Ranking {
    /// Trading profit and loss.
    #[default]
    Pnl,
    /// Traded volume.
    Volume,
}

/// Ranking period.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub enum Window {
    /// Last 24 hours.
    #[default]
    #[serde(rename = "24h")]
    Day,
    /// Last seven days.
    #[serde(rename = "7d")]
    Week,
    /// Last 30 days.
    #[serde(rename = "30d")]
    Month,
}

/// Top wallets, as of Lighter's most recent publication.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Leaderboard {
    /// Unix seconds, independent of our cache time.
    pub updated_at: i64,
    /// Highest ranked wallets first.
    pub entries: Vec<Leader>,
}

/// Wallet-level figures reported by Lighter for the requested period.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Leader {
    /// Position in the ranking, starting at one.
    pub rank: u32,
    /// Ethereum wallet address.
    pub l1_address: String,
    /// Account value in USD.
    pub account_value: Decimal,
    /// Profit and loss in USD.
    pub pnl: Decimal,
    /// Trading volume in USD.
    pub volume: Decimal,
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
    /// The records, under whichever list name the endpoint uses.
    pub items: Vec<T>,
    /// Opaque position of the next page.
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

/// A trading account: the main account of a wallet or one of its subaccounts.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Account {
    /// Lighter account ID. Fills, funding, PnL and the stream are keyed by it.
    pub account_index: i64,
    /// Owner's Ethereum address as Lighter spells it.
    pub l1_address: String,
    /// Observed: 0 main account, 1 subaccount.
    pub account_type: u8,
    /// 0 classic, 1 unified (spot balances back perp margin, so don't add both to equity).
    pub account_trading_mode: u8,
    /// Status code as sent. The tracker does not interpret it.
    pub status: u8,
    /// Cross collateral. Isolated collateral is in each position’s allocated margin.
    pub collateral: Decimal,
    /// USDC free to open positions or withdraw.
    pub available_balance: Decimal,
    /// Account equity in USDC as Lighter reports it.
    pub total_asset_value: Decimal,
    /// The part of the equity held in cross margin.
    pub cross_asset_value: Decimal,
    /// Includes markets traded before with zero size.
    pub positions: Vec<Position>,
    /// Spot balances, including empty ones.
    pub assets: Vec<Asset>,
    /// Unix microseconds.
    pub transaction_time: Option<i64>,
}

/// A perp position of one account in one market.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Position {
    /// Perp market ID.
    pub market_id: i64,
    /// Market symbol, e.g. `ETH`.
    pub symbol: String,
    /// 1 long, -1 short; `position` is the unsigned size.
    pub sign: i8,
    /// Size in the base asset, without a sign.
    pub position: Decimal,
    /// Average entry price in USDC.
    pub avg_entry_price: Decimal,
    /// Value in USDC at the mark price. See [`exposure`](crate::core::exposure) for the signed figure.
    pub position_value: Decimal,
    /// Profit or loss in USDC if closed at the mark price.
    pub unrealized_pnl: Decimal,
    /// PnL in USDC already realized on this position.
    pub realized_pnl: Decimal,
    /// Mark price at which the position is liquidated. Zero when there is none.
    pub liquidation_price: Decimal,
    /// Funding paid on this position so far, in USDC.
    pub total_funding_paid_out: Decimal,
    /// Margin set aside for an isolated position. Zero for cross.
    pub allocated_margin: Decimal,
    /// Percent, e.g. 5.00 is 20x max leverage.
    pub initial_margin_fraction: Decimal,
    /// 0 cross, 1 isolated.
    pub margin_mode: u8,
}

/// A spot balance of one account.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Asset {
    /// Spot asset ID.
    pub asset_id: i64,
    /// Asset symbol, e.g. `USDC`.
    pub symbol: String,
    /// Amount held, including what orders have locked.
    pub balance: Decimal,
    /// Part of the balance reserved by open orders.
    pub locked_balance: Decimal,
    /// Amount counted as perp margin, as Lighter reports it.
    pub margin_balance: Decimal,
    /// "enabled" or "disabled".
    pub margin_mode: String,
}

/// A fill. Both legs share `trade_id`; the account is the ask (seller) or bid (buyer).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Trade {
    /// Increasing ID that orders and deduplicates fills.
    pub trade_id: i64,
    /// Hash of the Lighter transaction that produced the fill.
    pub tx_hash: String,
    /// Regular fill, liquidation, deleveraging or settlement.
    #[serde(rename = "type")]
    pub kind: TradeType,
    /// Market ID. Perp and spot markets share one ID space.
    pub market_id: i64,
    /// Market symbol, e.g. `ETH` or `LIT/USDC`.
    pub market_symbol: String,
    /// Perp, spot or binary option.
    pub market_kind: MarketKind,
    /// Amount of the base asset.
    pub size: Decimal,
    /// Price in USDC.
    pub price: Decimal,
    /// Size times price, in USDC.
    pub usd_amount: Decimal,
    /// Order ID of the selling order. Serialized as a string.
    #[serde(serialize_with = "as_string")]
    pub ask_id: u64,
    /// Order ID of the buying order. Serialized as a string.
    #[serde(serialize_with = "as_string")]
    pub bid_id: u64,
    /// Account index of the seller.
    pub ask_account_id: i64,
    /// Account index of the buyer.
    pub bid_account_id: i64,
    /// The ask was the maker, so the bid was the taker.
    pub is_maker_ask: bool,
    /// Lighter block that holds the fill.
    pub block_height: i64,
    /// Unix milliseconds.
    pub timestamp: i64,
    /// Unix microseconds.
    pub transaction_time: Option<i64>,
    /// Fee rates as sent; the integrator fees next to them are millionths (100 = 1 bp).
    pub taker_fee: i32,
    /// Maker fee rate, in the same unit as `taker_fee`.
    pub maker_fee: i32,
    /// Taker's signed position before the fill, negative for a short.
    pub taker_position_size_before: Decimal,
    /// USDC the taker's position cost at entry, before the fill.
    pub taker_entry_quote_before: Decimal,
    /// The fill took the taker's position from or through zero. Lighter leaves it out otherwise.
    pub taker_position_sign_changed: bool,
    /// Maker's signed position before the fill, negative for a short.
    pub maker_position_size_before: Decimal,
    /// USDC the maker's position cost at entry, before the fill.
    pub maker_entry_quote_before: Decimal,
    /// The fill took the maker's position from or through zero. Lighter leaves it out otherwise.
    pub maker_position_sign_changed: bool,
    /// Realized PnL of the queried account when it sold. REST only: the stream never sends
    /// it, so `None` on a streamed fill is unknown. REST leaves it out when nothing was realized.
    pub ask_account_pnl: Option<Decimal>,
    /// Realized PnL of the queried account when it bought back a short. REST only, as above.
    pub bid_account_pnl: Option<Decimal>,
}

/// How a fill came about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TradeType {
    /// Order book fill.
    Trade,
    /// Forced close of an undercollateralized position.
    Liquidation,
    /// Auto-deleveraging.
    Deleverage,
    /// Settlement of a market that closed.
    MarketSettlement,
    /// A type this client does not know yet.
    #[default]
    #[serde(other)]
    Other,
}

/// The kind of market a fill happened in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MarketKind {
    /// Perpetual futures.
    Perps,
    /// Spot pairs.
    Spot,
    /// Binary options.
    Bo,
    /// A kind this client does not know yet.
    #[default]
    #[serde(other)]
    Other,
}

/// One funding payment on a perp position.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct PositionFunding {
    /// Unix seconds.
    pub timestamp: i64,
    /// Perp market ID.
    pub market_id: i64,
    /// Increasing ID that orders and deduplicates payments.
    pub funding_id: i64,
    /// Signed USDC for the account: negative means it paid.
    pub change: Decimal,
    /// Funding rate applied for the interval.
    pub rate: Decimal,
    /// Size the payment was computed on, in the base asset.
    pub position_size: Decimal,
    /// Side of the position at that time.
    pub position_side: PositionSide,
    /// Discount as sent by Lighter.
    pub discount: Decimal,
}

/// Direction of a position.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PositionSide {
    /// Long position.
    Long,
    /// Short position.
    Short,
    /// A side this client does not know yet.
    #[default]
    #[serde(other)]
    Other,
}

/// One PnL chart point. PnL is cumulative, so take differences for a period.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct PnlPoint {
    /// Unix seconds; the last point can be a partial, current one.
    pub timestamp: i64,
    /// Cumulative perp trading PnL in USDC.
    pub trade_pnl: Decimal,
    /// Cumulative spot trading PnL in USDC.
    pub trade_spot_pnl: Decimal,
    /// Perp and spot volume in USDC since the previous point.
    pub volume: Decimal,
}

/// `account_all` snapshot or delta. Map keys are market IDs, or asset IDs for `assets`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct AccountAll {
    /// Account index.
    pub account: i64,
    /// On a delta, `None` means unchanged, never an empty portfolio.
    pub assets: Option<BTreeMap<i64, Asset>>,
    /// Changed positions. A snapshot holds all of them.
    #[serde(deserialize_with = "null_as_default")]
    pub positions: BTreeMap<i64, Position>,
    /// New fills by market. A snapshot holds the latest of each market.
    #[serde(deserialize_with = "null_as_default")]
    pub trades: BTreeMap<i64, Vec<Trade>>,
    /// New funding payments by market.
    #[serde(deserialize_with = "null_as_default")]
    pub funding_histories: BTreeMap<i64, Vec<PositionFunding>>,
    /// Unix microseconds.
    pub transaction_time: Option<i64>,
}

/// `user_stats` collateral and margin figures.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct UserStats {
    /// Includes isolated margin, unlike `Account::collateral`.
    pub collateral: Decimal,
    /// The cross-margin figures alone. `None` if Lighter left them out.
    pub cross_stats: Option<CrossStats>,
    /// Equity in USDC, including isolated positions.
    pub portfolio_value: Decimal,
    /// Leverage as sent by Lighter, e.g. `0.48`.
    pub leverage: Decimal,
    /// USDC free to open positions or withdraw.
    pub available_balance: Decimal,
    /// Margin usage as sent by Lighter, e.g. `2.61`.
    pub margin_usage: Decimal,
    /// Buying power as sent by Lighter.
    pub buying_power: Decimal,
    /// 0 classic, 1 unified, as on [`Account`].
    pub account_trading_mode: u8,
}

/// The cross-margin part of [`UserStats`].
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CrossStats {
    /// Cross collateral, the figure REST reports on the account.
    pub collateral: Decimal,
    /// Equity of the cross-margin part in USDC.
    pub portfolio_value: Decimal,
}
