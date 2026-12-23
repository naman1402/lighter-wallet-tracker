use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::Response;
use tokio::sync::broadcast::{Receiver, error::RecvError};
use tokio::time::timeout;

use super::app::App;
use super::errors::ApiError;
use super::types::Frame;
use crate::tracker::{Tracker, Update, Wallet};

/// A client that takes no data for this long is dropped.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// Refuses an untracked wallet before upgrading, so the client sees the 404.
pub(super) async fn watch(
    State(app): State<App>,
    Path(address): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let (wallet, updates) = app.tracker.watch(&address).await?;
    Ok(upgrade.on_upgrade(move |socket| stream(socket, app.tracker, wallet, updates)))
}

/// Sends the snapshot and then every update, until the client leaves or the wallet is unsubscribed.
async fn stream(
    mut socket: WebSocket,
    tracker: Tracker,
    wallet: Wallet,
    mut updates: Receiver<Arc<Update>>,
) {
    let address = wallet.address.clone();
    let mut snapshot = Some(wallet);
    loop {
        if let Some(wallet) = snapshot.take() {
            let wallet = &wallet.into();
            if !send(&mut socket, &Frame::Snapshot { wallet }).await {
                return;
            }
        }
        let update = tokio::select! {
            message = socket.recv() => match message {
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => continue,
            },
            update = updates.recv() => update,
        };
        let sent = match update.as_deref() {
            Ok(Update::Account(data)) => send(&mut socket, &Frame::Account { data }).await,
            Ok(&Update::Stats { account, ref stats }) => {
                send(&mut socket, &Frame::Stats { account, stats }).await
            }
            // A lagging client missed updates, so it starts over like after a resync.
            Ok(Update::Resync) | Err(RecvError::Lagged(_)) => {
                let Ok((wallet, receiver)) = tracker.watch(&address).await else {
                    break;
                };
                // Unsubscribed and subscribed again meanwhile: that is another subscription.
                if !updates.same_channel(&receiver) {
                    break;
                }
                snapshot = Some(wallet);
                updates = receiver;
                true
            }
            Err(RecvError::Closed) => break,
        };
        if !sent {
            return;
        }
    }
    let _ = timeout(SEND_TIMEOUT, socket.send(Message::Close(None))).await;
}

async fn send(socket: &mut WebSocket, frame: &Frame<'_>) -> bool {
    let Ok(text) = serde_json::to_string(frame) else {
        return false;
    };
    let sent = timeout(SEND_TIMEOUT, socket.send(Message::Text(text.into()))).await;
    matches!(sent, Ok(Ok(())))
}
