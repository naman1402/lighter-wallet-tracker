use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

use tokio::net::TcpListener;

use super::route::router;
use crate::data::lighter::{Client, Error, Leaderboard, LeaderboardQuery};

type Boards = HashMap<LeaderboardQuery, (Instant, Leaderboard)>;
use crate::tracker::Tracker;

/// What every request handler shares. Cheap to clone.
#[derive(Debug, Clone)]
pub struct App {
    pub(super) client: Client,
    pub(super) tracker: Tracker,
    boards: Arc<Mutex<Boards>>,
}

impl App {
    /// Share the mainnet client and tracker across requests.
    pub fn new(client: Client, tracker: Tracker) -> Self {
        Self {
            client,
            tracker,
            boards: Default::default(),
        }
    }

    pub(super) async fn leaderboard(&self, query: LeaderboardQuery) -> Result<Leaderboard, Error> {
        // Serialize cache misses so simultaneous home page visits share one upstream call.
        let mut boards = self.boards.lock().await;
        if let Some((at, board)) = boards.get(&query)
            && at.elapsed() < Duration::from_secs(300)
        {
            return Ok(board.clone());
        }
        let board = self.client.pnl_leaderboard(query).await?;
        boards.insert(query, (Instant::now(), board.clone()));
        Ok(board)
    }
}

/// Serves the API until `shutdown` completes and the open requests have ended.
/// WebSockets are not awaited. Shutting the tracker down inside `shutdown` asks them to close.
pub async fn serve(
    listener: TcpListener,
    app: App,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    axum::serve(listener, router(app))
        .with_graceful_shutdown(shutdown)
        .await
}
