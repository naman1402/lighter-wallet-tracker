//! Read-only access to Lighter Core: REST history and the account WebSocket.
//!
//! Prices, sizes and PnL are exact [`rust_decimal::Decimal`]s. Public limits are
//! 60 REST requests and 200 WebSocket messages per minute per IP; pacing is the
//! caller's job.

mod client;
mod types;
mod ws;

pub use client::{Client, Resolution};
pub use types::{
    Account, AccountAll, Asset, MarketKind, Page, PnlPoint, Position, PositionFunding,
    PositionSide, Trade, TradeType, UserStats,
};
pub use ws::{Connection, Event, connect};

/// Mainnet REST base URL.
pub const MAINNET_API: &str = "https://mainnet.zklighter.elliot.ai";
/// Testnet REST base URL.
pub const TESTNET_API: &str = "https://api.testnet.lighter.xyz";
/// Mainnet read-only WebSocket URL.
pub const MAINNET_WS: &str = "wss://mainnet.zklighter.elliot.ai/stream?readonly=true";
/// Testnet read-only WebSocket URL.
pub const TESTNET_WS: &str = "wss://api.testnet.lighter.xyz/stream?readonly=true";

/// Errors from the Lighter REST client and WebSocket.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("http request failed: {0}")]
    Http(#[from] reqwest::Error),
    /// Non-2xx response without a Lighter error body (proxy errors, outages).
    #[error("http {status}: {body}")]
    Status { status: u16, body: String },
    /// Lighter rejected the request, e.g. 21103 bad address, 23000 rate limited.
    #[error("lighter error {code}: {message}")]
    Api { code: i64, message: String },
    #[error("unexpected response: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("websocket: {0}")]
    WebSocket(Box<tokio_tungstenite::tungstenite::Error>),
    /// The socket is gone (server close, shutdown, stale or lagging consumer).
    #[error("websocket closed: {0}")]
    Closed(String),
}

impl From<tokio_tungstenite::tungstenite::Error> for Error {
    fn from(err: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::WebSocket(Box::new(err))
    }
}
