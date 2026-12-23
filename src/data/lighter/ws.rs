use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tokio::time::{Instant, interval_at, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::USER_AGENT;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use super::Error;
use super::types::{AccountAll, ResultCode, UserStats};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Lighter closes sockets silent for 2 minutes; ping frames don't count toward message limits.
const PING_EVERY: Duration = Duration::from_secs(30);
/// No frame at all, not even a pong, for this long means the link is dead.
const STALE_AFTER: Duration = Duration::from_secs(90);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// A peer that stops reading would otherwise block the pump, and with it the stale check.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// Events held for a slow consumer before the connection is dropped as lagging.
const EVENT_BUFFER: usize = 4096;

/// Stream output. A failed socket ends with `Disconnected`; dropping the `Connection` just closes the receiver.
#[derive(Debug)]
pub enum Event {
    /// `snapshot` marks the subscribe reply; otherwise a delta.
    AccountAll {
        /// The full state sent in reply to a subscribe.
        snapshot: bool,
        /// The account's portfolio and its new fills and funding.
        data: AccountAll,
    },
    /// Margin figures of one account.
    UserStats {
        /// The first figures sent in reply to a subscribe.
        snapshot: bool,
        /// Account index, taken from the channel name.
        account: i64,
        /// The figures, complete each time.
        stats: UserStats,
    },
    /// Lighter rejected a request, e.g. 30005 invalid channel. The socket stays open.
    /// Errors can omit the channel, so track snapshot acknowledgements separately.
    Error {
        /// Lighter's result code.
        code: i64,
        /// Lighter's explanation.
        message: String,
    },
    /// The server is draining: connect again now. This socket streams until it closes.
    Shutdown,
    /// Last event before the receiver closes: reconnect, resubscribe and backfill over REST.
    Disconnected(Error),
}

/// A live read-only connection. Dropping it closes the socket.
#[derive(Debug)]
pub struct Connection {
    outgoing: mpsc::UnboundedSender<String>,
}

impl Connection {
    /// Subscribes to `account_all` and `user_stats`. Unsubscribe before retrying a partially confirmed pair.
    pub fn subscribe(&self, account: i64) -> Result<(), Error> {
        self.send("subscribe", account)
    }

    /// Unsubscribes both channels of the account.
    pub fn unsubscribe(&self, account: i64) -> Result<(), Error> {
        self.send("unsubscribe", account)
    }

    fn send(&self, kind: &str, account: i64) -> Result<(), Error> {
        for channel in ["account_all", "user_stats"] {
            let message =
                serde_json::json!({ "type": kind, "channel": format!("{channel}/{account}") });
            self.outgoing
                .send(message.to_string())
                .map_err(|_| Error::Closed("connection ended".into()))?;
        }
        Ok(())
    }
}

/// Connects, waits for Lighter's greeting and streams events on the returned receiver.
pub async fn connect(url: &str) -> Result<(Connection, mpsc::Receiver<Event>), Error> {
    let socket = timeout(CONNECT_TIMEOUT, handshake(url))
        .await
        .map_err(|_| Error::Closed("connect timed out".into()))??;
    let (outgoing, commands) = mpsc::unbounded_channel();
    let (events, received) = mpsc::channel(EVENT_BUFFER);
    tokio::spawn(run(socket, commands, events));
    Ok((Connection { outgoing }, received))
}

async fn handshake(url: &str) -> Result<Socket, Error> {
    let mut request = url.into_client_request()?;
    // Lighter's CDN answers 403 to handshakes without a User-Agent.
    request
        .headers_mut()
        .insert(USER_AGENT, HeaderValue::from_static(super::AGENT));
    let (mut socket, _) = connect_async(request).await?;
    // A draining server accepts and then closes with 1012, so only the greeting proves the socket works.
    loop {
        return match socket.next().await {
            Some(Ok(Message::Text(text)))
                if serde_json::from_str::<Envelope>(&text)?.kind == "connected" =>
            {
                Ok(socket)
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(Message::Close(frame))) => Err(closed(frame)),
            Some(Ok(other)) => Err(Error::Closed(format!("expected greeting, got {other}"))),
            Some(Err(err)) => Err(err.into()),
            None => Err(Error::Closed("closed before greeting".into())),
        };
    }
}

async fn run(
    mut socket: Socket,
    mut commands: mpsc::UnboundedReceiver<String>,
    events: mpsc::Sender<Event>,
) {
    match pump(&mut socket, &mut commands, &events).await {
        Ok(()) => {
            let _ = socket.close(None).await;
        }
        Err(reason) => {
            drop(socket);
            // Subscribing must fail from now on, even while the consumer still drains events.
            drop(commands);
            // The consumer may be gone already; nothing left to tell then.
            let _ = events.send(Event::Disconnected(reason)).await;
        }
    }
}

/// Returns `Ok` when our side hung up, `Err` with the reason when the link failed.
async fn pump(
    socket: &mut Socket,
    commands: &mut mpsc::UnboundedReceiver<String>,
    events: &mpsc::Sender<Event>,
) -> Result<(), Error> {
    let mut keepalive = interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    let mut last_frame = Instant::now();
    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(text) = command else { return Ok(()) };
                send(socket, Message::text(text)).await?;
            }
            frame = socket.next() => {
                let frame = frame.ok_or_else(|| Error::Closed("stream ended".into()))??;
                last_frame = Instant::now();
                match frame {
                    // An undecodable frame drops the link, so the caller resyncs instead of missing an update.
                    Message::Text(text) => match decode(&text)? {
                        Incoming::Event(event) => match events.try_send(event) {
                            Ok(()) => {}
                            Err(TrySendError::Full(_)) => return Err(Error::Closed("event consumer lagging".into())),
                            Err(TrySendError::Closed(_)) => return Ok(()),
                        },
                        Incoming::Ping => send(socket, Message::text(r#"{"type":"pong"}"#)).await?,
                        Incoming::Ignored => {}
                    },
                    Message::Close(frame) => return Err(closed(frame)),
                    // tungstenite answers ping frames itself; pongs only refresh `last_frame`.
                    _ => {}
                }
            }
            _ = keepalive.tick() => {
                if last_frame.elapsed() >= STALE_AFTER {
                    return Err(Error::Closed("no frames from server".into()));
                }
                send(socket, Message::Ping(Default::default())).await?;
            }
        }
    }
}

async fn send(socket: &mut Socket, message: Message) -> Result<(), Error> {
    let sent = timeout(SEND_TIMEOUT, socket.send(message)).await;
    Ok(sent.map_err(|_| Error::Closed("send timed out".into()))??)
}

fn closed(frame: Option<CloseFrame>) -> Error {
    Error::Closed(frame.map_or_else(
        || "closed without reason".into(),
        |frame| format!("{} {}", u16::from(frame.code), frame.reason),
    ))
}

enum Incoming {
    Event(Event),
    Ping,
    Ignored,
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default, rename = "type")]
    kind: String,
    error: Option<ResultCode>,
}

#[derive(Deserialize)]
struct StatsMessage {
    channel: String,
    stats: UserStats,
}

fn decode(text: &str) -> Result<Incoming, Error> {
    let envelope: Envelope = serde_json::from_str(text)?;
    if let Some(err) = envelope.error {
        return Ok(Incoming::Event(Event::Error {
            code: err.code,
            message: err.message,
        }));
    }
    let (stage, channel) = envelope
        .kind
        .split_once('/')
        .unwrap_or((&envelope.kind, ""));
    let snapshot = stage == "subscribed";
    let event = match (stage, channel) {
        ("subscribed" | "update", "account_all") => Event::AccountAll {
            snapshot,
            data: serde_json::from_str(text)?,
        },
        ("subscribed" | "update", "user_stats") => {
            let message: StatsMessage = serde_json::from_str(text)?;
            // Only the channel name ("user_stats:{account}") says whose stats these are.
            let account = message
                .channel
                .rsplit_once(':')
                .and_then(|(_, id)| id.parse().ok())
                .ok_or_else(|| {
                    Error::Decode(serde::de::Error::custom(
                        "user_stats channel without account",
                    ))
                })?;
            Event::UserStats {
                snapshot,
                account,
                stats: message.stats,
            }
        }
        ("shutdown", _) => Event::Shutdown,
        ("ping", _) => return Ok(Incoming::Ping),
        // connected, pong, unsubscribe replies and channels never subscribed here.
        _ => return Ok(Incoming::Ignored),
    };
    Ok(Incoming::Event(event))
}
