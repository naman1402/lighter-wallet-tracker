use std::collections::{HashMap, VecDeque};
use std::future::pending;
use std::pin::Pin;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::{Instant, Interval, MissedTickBehavior, interval, sleep};

use crate::data::lighter::{self, Connection, Error, Event};

/// Each change sends two messages; Lighter allows 200 per minute and IP.
const CHANGE_EVERY: Duration = Duration::from_millis(700);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

pub(super) type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// No wait before the first retry, then 1, 2, 4... up to 60 seconds.
pub(super) fn backoff(failures: u32) -> Duration {
    match failures {
        0 => Duration::ZERO,
        n => Duration::from_secs(1 << (n - 1).min(6)).min(MAX_BACKOFF),
    }
}

type Connected = Result<(Connection, mpsc::Receiver<Event>), Error>;

struct Link {
    connection: Connection,
    events: mpsc::Receiver<Event>,
    opened: Instant,
}

/// The shared upstream connection: reconnects, and paces subscriptions.
pub(super) struct Stream {
    url: String,
    link: Option<Link>,
    connecting: Option<BoxFuture<Connected>>,
    failures: u32,
    /// Accounts to stream and when each was requested on the current link.
    accounts: HashMap<i64, Option<Instant>>,
    /// Accounts waiting for their request, oldest first, so retries queue behind first requests.
    waiting: VecDeque<i64>,
    /// Accounts still subscribed upstream but no longer wanted.
    dropped: Vec<i64>,
    pace: Interval,
}

impl Stream {
    pub fn new(url: String) -> Self {
        let mut pace = interval(CHANGE_EVERY);
        pace.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Self {
            url,
            link: None,
            connecting: None,
            failures: 0,
            accounts: HashMap::new(),
            waiting: VecDeque::new(),
            dropped: Vec::new(),
            pace,
        }
    }

    /// Queues a subscribe. Asking again pauses the account's events until a fresh snapshot.
    pub fn subscribe(&mut self, account: i64) {
        self.accounts.insert(account, None);
        if !self.waiting.contains(&account) {
            self.waiting.push_back(account);
        }
        if self.link.is_none() {
            self.connect();
        }
    }

    /// Queues an unsubscribe, or hangs up when no account is left.
    pub fn unsubscribe(&mut self, account: i64) {
        if self.accounts.remove(&account).flatten().is_some() {
            self.dropped.push(account);
        }
        self.waiting.retain(|waiting| *waiting != account);
        if self.accounts.is_empty() {
            self.connecting = None;
            if self.link_is_stable() {
                self.failures = 0;
            }
            self.hang_up();
        }
    }

    /// How long ago the account was requested on the current link.
    pub fn waited(&self, account: i64) -> Option<Duration> {
        let requested = self.accounts.get(&account).copied().flatten()?;
        Some(requested.elapsed())
    }

    /// Replaces a link that no longer answers.
    pub fn restart(&mut self) {
        self.reconnect();
        self.hang_up();
    }

    /// The next event of a requested account. An error means no subscription is
    /// live any more; reconnecting continues on the next call. Cancel safe.
    pub async fn next(&mut self) -> Result<Event, Error> {
        loop {
            let unsent =
                self.link.is_some() && !(self.dropped.is_empty() && self.waiting.is_empty());
            tokio::select! {
                result = or_pending(self.connecting.as_mut()) => {
                    self.connecting = None;
                    self.on_connect(result)?;
                }
                event = or_pending(self.link.as_mut().map(|link| link.events.recv())) => match event {
                    // The draining link keeps streaming until its replacement is up.
                    Some(Event::Shutdown) => self.reconnect(),
                    Some(Event::Disconnected(error)) => {
                        self.restart();
                        return Err(error);
                    }
                    Some(event) if self.is_requested(&event) => return Ok(event),
                    Some(_) => {}
                    None => {
                        self.restart();
                        return Err(Error::Closed("stream ended".into()));
                    }
                },
                _ = self.pace.tick(), if unsent => self.send_change(),
            }
        }
    }

    fn on_connect(&mut self, result: Connected) -> Result<(), Error> {
        let draining = self.link.is_some();
        match result {
            Ok((connection, events)) => {
                // shortcut: replacing a draining link costs a REST backfill per account, overlap both until each account has its new snapshot if deploys exhaust the quota
                self.hang_up();
                self.link = Some(Link {
                    connection,
                    events,
                    opened: Instant::now(),
                });
                if draining {
                    return Err(Error::Closed("server draining".into()));
                }
            }
            Err(error) => {
                self.failures += 1;
                self.connect();
                if !draining {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn link_is_stable(&self) -> bool {
        self.link
            .as_ref()
            .is_some_and(|link| link.opened.elapsed() >= MAX_BACKOFF)
    }

    /// Only a link that lasted resets the backoff, so a flapping server is not hammered.
    fn reconnect(&mut self) {
        if self.connecting.is_some() {
            return;
        }
        self.failures = if self.link_is_stable() {
            0
        } else {
            self.failures + 1
        };
        self.connect();
    }

    fn connect(&mut self) {
        if self.connecting.is_some() {
            return;
        }
        let (url, delay) = (self.url.clone(), backoff(self.failures));
        self.connecting = Some(Box::pin(async move {
            sleep(delay).await;
            lighter::connect(&url).await
        }));
    }

    fn hang_up(&mut self) {
        self.link = None;
        self.dropped.clear();
        for requested in self.accounts.values_mut() {
            *requested = None;
        }
        self.waiting = self.accounts.keys().copied().collect();
    }

    /// False for leftovers of an account dropped, or dropped and added again, since.
    fn is_requested(&self, event: &Event) -> bool {
        match event {
            Event::AccountAll { data, .. } => self.waited(data.account).is_some(),
            Event::UserStats { account, .. } => self.waited(*account).is_some(),
            _ => true,
        }
    }

    /// Sends one queued change. A dead link reports itself as an event, so errors need no handling.
    fn send_change(&mut self) {
        let Some(link) = &self.link else { return };
        if let Some(account) = self.dropped.pop() {
            let _ = link.connection.unsubscribe(account);
            return;
        }
        if let Some(account) = self.waiting.pop_front() {
            self.accounts.insert(account, Some(Instant::now()));
            let _ = link.connection.subscribe(account);
        }
    }
}

/// Awaits an optional future; an empty slot never completes.
async fn or_pending<T>(future: Option<impl Future<Output = T>>) -> T {
    match future {
        Some(future) => future.await,
        None => pending().await,
    }
}
