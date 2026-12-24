use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::time::Instant;

use super::route::router;
use crate::data::lighter::{Client, Error, Leaderboard, LeaderboardQuery};
use crate::tracker::Tracker;

type Board = Arc<Mutex<Option<(Instant, Leaderboard)>>>;

/// What every request handler shares. Cheap to clone.
#[derive(Debug, Clone)]
pub struct App {
    pub(super) client: Client,
    pub(super) tracker: Tracker,
    boards: Arc<Mutex<HashMap<LeaderboardQuery, Board>>>,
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
        // One lock per ranking: simultaneous visits share one upstream call,
        // and a slow ranking does not hold up the cached ones.
        let cell = self.boards.lock().await.entry(query).or_default().clone();
        let mut held = cell.lock().await;
        if let Some((at, board)) = &*held
            && at.elapsed() < Duration::from_secs(300)
        {
            return Ok(board.clone());
        }
        let board = self.client.pnl_leaderboard(query).await?;
        *held = Some((Instant::now(), board.clone()));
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
