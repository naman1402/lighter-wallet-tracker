//! Read-only access to Lighter Core: REST history and the account WebSocket.
//!
//! Prices, sizes and PnL are [`rust_decimal::Decimal`]s, exact up to 28 significant digits. Public limits are
//! 60 REST requests and 200 WebSocket messages per minute per IP; pacing is the
//! caller's job.

mod client;
mod types;
mod ws;

pub use client::{Client, Resolution};
pub use types::{
    Account, AccountAll, Asset, CrossStats, Leader, Leaderboard, LeaderboardQuery, MarketKind,
    Page, PnlPoint, Position, PositionFunding, PositionSide, Ranking, Trade, TradeType, UserStats,
    Window,
};
pub use ws::{Connection, Event, connect};

/// Mainnet REST base URL.
pub const MAINNET_API: &str = "https://mainnet.zklighter.elliot.ai";
/// Mainnet read-only WebSocket URL.
pub const MAINNET_WS: &str = "wss://mainnet.zklighter.elliot.ai/stream?readonly=true";

/// Sent by both transports. Lighter's CDN answers 403 without a User-Agent.
const AGENT: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));

/// Errors from the Lighter REST client and WebSocket.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A PnL period that starts before 1970 or ends before it starts. Nothing was requested.
    #[error("PnL requires 0 <= start <= end in Unix seconds")]
    InvalidTimeRange,
    /// The request got no answer: DNS, TLS, timeout or a dropped connection.
    #[error("http request failed: {0}")]
    Http(#[from] reqwest::Error),
    /// Non-2xx response without a Lighter error body (proxy errors, outages).
    #[error("http {status}: {body}")]
    Status {
        /// HTTP status code.
        status: u16,
        /// First 512 bytes of the response body.
        body: String,
    },
    /// Lighter rejected the request, e.g. 21103 bad address, 23000 rate limited.
    #[error("lighter error {code}: {message}")]
    Api {
        /// Lighter's result code.
        code: i64,
        /// Lighter's explanation.
        message: String,
    },
    /// The answer was not the JSON this client expects.
    #[error("unexpected response: {0}")]
    Decode(#[from] serde_json::Error),
    /// The WebSocket handshake or a frame failed.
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
