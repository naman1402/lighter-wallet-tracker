//! Stateless wallet queries and calculations over the Lighter data layer.

mod address;
mod pnl;
mod wallet;

pub use address::normalize_address;
pub(crate) use address::trading_accounts;
pub use pnl::{PnlChange, WalletPnl, wallet_pnl};
pub(crate) use wallet::is_trading_fill;
pub use wallet::{
    AccountTrade, Error, FillPnl, MAX_RECENT_TRADES, Portfolio, PositionAction, Side, Totals,
    exposure, merge_trades, portfolio, recent_trades,
};
