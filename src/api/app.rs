use std::io;

use tokio::net::TcpListener;

use super::route::router;
use crate::data::lighter::Client;
use crate::tracker::Tracker;

/// What every request handler shares. Cheap to clone.
#[derive(Debug, Clone)]
pub struct App {
    pub(super) client: Client,
    pub(super) tracker: Tracker,
}

impl App {
    /// `client` answers PnL queries, which the tracker does not hold.
    pub fn new(client: Client, tracker: Tracker) -> Self {
        Self { client, tracker }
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
