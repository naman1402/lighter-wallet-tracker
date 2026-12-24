use axum::Router;
use axum::routing::get;

use super::app::App;
use super::{handler, ws};

pub(super) fn router(app: App) -> Router {
    Router::new()
        .route("/health", get(handler::health))
        .route("/leaderboard", get(handler::leaderboard))
        .route("/wallets/{address}/preview", get(handler::preview))
        .route("/wallets", get(handler::list))
        .route(
            "/wallets/{address}",
            get(handler::wallet)
                .put(handler::subscribe)
                .delete(handler::unsubscribe),
        )
        .route("/wallets/{address}/trades", get(handler::trades))
        .route("/wallets/{address}/funding", get(handler::funding))
        .route("/wallets/{address}/pnl", get(handler::pnl))
        .route("/wallets/{address}/ws", get(ws::watch))
        .with_state(app)
}
