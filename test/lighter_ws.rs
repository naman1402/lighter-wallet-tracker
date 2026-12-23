use futures_util::{SinkExt, StreamExt};
use lighter_wallet_tracker::data::lighter::{self, Error, Event, MarketKind};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

async fn next_json(ws: &mut WebSocketStream<TcpStream>) -> Value {
    let message = ws.next().await.unwrap().unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

/// Replays real mainnet frames, then pings, drains and closes like a restarting Lighter server.
#[tokio::test]
async fn stream_decodes_lighter_frames_and_reports_disconnect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        ws.send(Message::text(r#"{"session_id":"s","type":"connected"}"#))
            .await
            .unwrap();
        let subscribes = [next_json(&mut ws).await, next_json(&mut ws).await];
        for line in include_str!("fixtures/ws.ndjson").lines() {
            ws.send(Message::text(line)).await.unwrap();
        }
        ws.send(Message::text(r#"{"type":"ping"}"#)).await.unwrap();
        let pong = next_json(&mut ws).await;
        ws.send(Message::text(r#"{"type":"shutdown","close_in_ms":7350}"#))
            .await
            .unwrap();
        let restart = CloseFrame {
            code: CloseCode::Restart,
            reason: "server shutting down".into(),
        };
        ws.close(Some(restart)).await.unwrap();
        (subscribes, pong)
    });

    let (connection, mut events) = lighter::connect(&url).await.unwrap();
    connection.subscribe(314233).unwrap();
    let mut received = Vec::new();
    while let Some(event) = events.recv().await {
        received.push(event);
    }
    let (subscribes, pong) = server.await.unwrap();

    assert_eq!(
        subscribes,
        [
            json!({"type": "subscribe", "channel": "account_all/314233"}),
            json!({"type": "subscribe", "channel": "user_stats/314233"}),
        ]
    );
    assert_eq!(pong, json!({"type": "pong"}));
    let [
        Event::AccountAll {
            snapshot: true,
            data: snap,
        },
        Event::AccountAll {
            snapshot: false,
            data: delta,
        },
        Event::AccountAll {
            snapshot: false,
            data: fill,
        },
        Event::UserStats {
            snapshot: false,
            account: 314233,
            ..
        },
        Event::Error { code: 30005, .. },
        Event::Shutdown { close_in_ms: 7350 },
        Event::Disconnected(Error::Closed(reason)),
    ] = &received[..]
    else {
        panic!("{received:#?}")
    };
    assert_eq!(snap.assets.as_ref().map(|assets| assets.len()), Some(3));
    assert_eq!(delta.assets, None, "null assets on a delta means unchanged");
    assert_eq!(fill.trades[&2049][0].market_kind, MarketKind::Spot);
    assert_eq!(reason, "1012 server shutting down");
}
