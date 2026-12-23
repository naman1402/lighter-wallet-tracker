use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior, interval};

use super::account::TrackedAccount;
use super::rest::{Job, Reply, Rest, is_rejection};
use super::stream::Stream;
use crate::core::normalize_address;
use crate::data::lighter::{self, AccountAll, Client, Event, UserStats};

/// Lighter streams at most 200 unique accounts per IP.
const MAX_ACCOUNTS: usize = 200;
const COMMAND_BUFFER: usize = 64;
/// Updates held for a slow watcher before it lags.
const UPDATE_BUFFER: usize = 256;
const HOUSEKEEPING_EVERY: Duration = Duration::from_secs(10);
const RECONCILE_AFTER: Duration = Duration::from_secs(300);
/// Time Lighter gets to answer a subscribe with both snapshots.
const ACK_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a tracker call failed. Upstream failures are not errors here: see [`Wallet::error`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The address is not `0x` followed by 40 hex digits.
    #[error("expected 0x followed by 40 hex digits")]
    InvalidAddress,
    /// The wallet is not tracked. Subscribe first.
    #[error("wallet is not subscribed")]
    NotSubscribed,
    /// The tracker is full. Unsubscribe a wallet to make room.
    #[error("at most {MAX_ACCOUNTS} wallets can be tracked")]
    TooManyWallets,
    /// The tracker was shut down or its task ended.
    #[error("tracker has stopped")]
    Stopped,
}

/// A tracked wallet at one moment.
#[derive(Debug, Clone)]
pub struct Wallet {
    /// Lowercase address.
    pub address: String,
    /// Lighter has returned the account list. Until then, empty `accounts` means unknown.
    pub resolved: bool,
    /// Latest upstream failure, cleared once a retry gets through.
    pub error: Option<String>,
    /// By account index.
    pub accounts: Vec<TrackedAccount>,
    /// Accounts of this wallet left out by the limit of 200 streamed accounts.
    pub omitted: Vec<i64>,
}

/// A live change to a wallet.
#[derive(Debug)]
pub enum Update {
    /// Changed positions and assets, plus fills and funding not seen before.
    /// `assets: None` means unchanged.
    Account(AccountAll),
    /// New margin figures of one account, complete each time.
    Stats {
        /// Account index.
        account: i64,
        /// The figures that replace the earlier ones.
        stats: UserStats,
    },
    /// More than a delta changed: call [`Tracker::watch`] again for fresh state.
    Resync,
}

type Watch = (Wallet, broadcast::Receiver<Arc<Update>>);

enum Command {
    Subscribe(String, oneshot::Sender<Result<bool, Error>>),
    Unsubscribe(String, oneshot::Sender<bool>),
    List(oneshot::Sender<Vec<String>>),
    Watch(String, oneshot::Sender<Result<Watch, Error>>),
    Shutdown(oneshot::Sender<()>),
}

/// Cheap handle to the tracker task. Tracking ends with [`shutdown`](Self::shutdown)
/// or when the last handle is dropped. Dropping a watcher unsubscribes nothing.
#[derive(Debug, Clone)]
pub struct Tracker {
    commands: mpsc::Sender<Command>,
}

impl Tracker {
    /// Spawns the tracker. Panics outside a Tokio runtime.
    pub fn start(client: Client, ws_url: impl Into<String>) -> Self {
        let (commands, received) = mpsc::channel(COMMAND_BUFFER);
        let manager = Manager {
            wallets: HashMap::new(),
            accounts: HashMap::new(),
            rest: Rest::new(client),
            stream: Stream::new(ws_url.into()),
            stream_error: None,
            runs: 0,
        };
        tokio::spawn(async move {
            // All state is dropped by the time the caller hears back.
            if let Some(done) = manager.run(received).await {
                let _ = done.send(());
            }
        });
        Self { commands }
    }

    /// Starts tracking without waiting for Lighter. Returns false if already tracked.
    pub async fn subscribe(&self, address: &str) -> Result<bool, Error> {
        let address = normalize_address(address).ok_or(Error::InvalidAddress)?;
        self.request(|reply| Command::Subscribe(address, reply))
            .await?
    }

    /// Stops tracking and discards the wallet's state. Returns false if it was not tracked.
    pub async fn unsubscribe(&self, address: &str) -> Result<bool, Error> {
        let address = normalize_address(address).ok_or(Error::InvalidAddress)?;
        self.request(|reply| Command::Unsubscribe(address, reply))
            .await
    }

    /// Tracked addresses, sorted.
    pub async fn list(&self) -> Result<Vec<String>, Error> {
        self.request(Command::List).await
    }

    /// Current state of a tracked wallet.
    pub async fn snapshot(&self, address: &str) -> Result<Wallet, Error> {
        Ok(self.watch(address).await?.0)
    }

    /// Current state and every update after it. Watch again when the receiver lags;
    /// it closes when the wallet is unsubscribed.
    pub async fn watch(&self, address: &str) -> Result<Watch, Error> {
        let address = normalize_address(address).ok_or(Error::InvalidAddress)?;
        self.request(|reply| Command::Watch(address, reply)).await?
    }

    /// Stops tracking for every handle and waits until it has stopped.
    pub async fn shutdown(&self) {
        // Already stopped is what the caller asked for.
        let _ = self.request(Command::Shutdown).await;
    }

    async fn request<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Result<T, Error> {
        let (reply, answer) = oneshot::channel();
        let sent = self.commands.send(command(reply)).await;
        sent.map_err(|_| Error::Stopped)?;
        answer.await.map_err(|_| Error::Stopped)
    }
}

struct Subscription {
    updates: broadcast::Sender<Arc<Update>>,
    /// When the next account discovery and REST cross-check is due.
    due: Instant,
    resolved: bool,
    error: Option<String>,
    omitted: Vec<i64>,
}

/// Owns all state. Runs in one task, so nothing needs a lock.
struct Manager {
    wallets: HashMap<String, Subscription>,
    accounts: HashMap<i64, TrackedAccount>,
    rest: Rest,
    stream: Stream,
    stream_error: Option<String>,
    /// Numbers backfills, so late pages cannot settle a newer one.
    runs: u64,
}

impl Manager {
    async fn run(mut self, mut commands: mpsc::Receiver<Command>) -> Option<oneshot::Sender<()>> {
        let mut housekeeping = interval(HOUSEKEEPING_EVERY);
        housekeeping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                command = commands.recv() => match command? {
                    Command::Shutdown(done) => return Some(done),
                    command => self.on_command(command),
                },
                event = self.stream.next() => match event {
                    Ok(event) => self.on_event(event),
                    Err(error) => self.on_stream_down(&error),
                },
                reply = self.rest.next() => match reply {
                    Ok(reply) => self.on_reply(reply),
                    Err((job, error)) => self.on_failure(&job, &error),
                },
                _ = housekeeping.tick() => {
                    self.check_acknowledgements();
                    self.reconcile();
                }
            }
        }
    }

    /// Answers a caller; a failed send only means it stopped waiting.
    fn on_command(&mut self, command: Command) {
        match command {
            Command::Subscribe(address, reply) => {
                let _ = reply.send(self.subscribe(address));
            }
            Command::Unsubscribe(address, reply) => {
                let _ = reply.send(self.unsubscribe(&address));
            }
            Command::List(reply) => {
                let mut addresses: Vec<_> = self.wallets.keys().cloned().collect();
                addresses.sort_unstable();
                let _ = reply.send(addresses);
            }
            Command::Watch(address, reply) => {
                let _ = reply.send(self.watch(address));
            }
            Command::Shutdown(_) => {} // Ends `run` before it gets here.
        }
    }

    fn subscribe(&mut self, address: String) -> Result<bool, Error> {
        if self.wallets.contains_key(&address) {
            return Ok(false);
        }
        if self.wallets.len() >= MAX_ACCOUNTS {
            return Err(Error::TooManyWallets);
        }
        let subscription = Subscription {
            updates: broadcast::Sender::new(UPDATE_BUFFER),
            due: Instant::now() + RECONCILE_AFTER,
            resolved: false,
            error: None,
            omitted: Vec::new(),
        };
        self.wallets.insert(address.clone(), subscription);
        self.rest.discover(address);
        Ok(true)
    }

    fn unsubscribe(&mut self, address: &str) -> bool {
        if self.wallets.remove(address).is_none() {
            return false;
        }
        let owned = self.accounts.extract_if(|_, a| a.wallet == address);
        for (id, _) in owned {
            self.stream.unsubscribe(id);
        }
        // The freed slots can go to accounts left out by the limit.
        let now = Instant::now();
        for wallet in self.wallets.values_mut().filter(|w| !w.omitted.is_empty()) {
            wallet.due = now;
        }
        self.drop_stale_jobs();
        true
    }

    fn watch(&self, address: String) -> Result<Watch, Error> {
        let wallet = self.wallets.get(&address).ok_or(Error::NotSubscribed)?;
        let accounts = self.accounts.values();
        let mut accounts: Vec<_> = accounts.filter(|a| a.wallet == address).cloned().collect();
        accounts.sort_unstable_by_key(|a| a.account.account_index);
        let streaming = accounts.iter().all(|a| a.live && a.stats_live);
        let snapshot = Wallet {
            address,
            resolved: wallet.resolved,
            error: wallet
                .error
                .as_ref()
                .or(self.stream_error.as_ref().filter(|_| !streaming))
                .cloned(),
            accounts,
            omitted: wallet.omitted.clone(),
        };
        Ok((snapshot, wallet.updates.subscribe()))
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::AccountAll { snapshot, data } => {
                let id = data.account;
                let Some(account) = self.accounts.get_mut(&id) else {
                    return;
                };
                let delta = account.apply(snapshot, data);
                if snapshot {
                    self.stream_error = None;
                    // Only now does the stream cover whatever REST is too early to show.
                    self.backfill(id);
                    self.publish(id, Update::Resync);
                } else {
                    self.publish(id, Update::Account(delta));
                }
            }
            Event::UserStats {
                snapshot,
                account,
                stats,
                ..
            } => {
                if let Some(tracked) = self.accounts.get_mut(&account) {
                    tracked.apply_stats(snapshot, stats.clone());
                    self.publish(account, Update::Stats { account, stats });
                    if snapshot {
                        // `stats_live` and the wallet's visible error changed too.
                        self.publish(account, Update::Resync);
                    }
                }
            }
            Event::Error { code, message } => {
                let error = lighter::Error::Api { code, message };
                self.stream_error = Some(error.to_string());
                self.resync_all();
            }
            Event::Shutdown | Event::Disconnected(_) => {} // Consumed by `Stream`.
        }
    }

    fn on_stream_down(&mut self, error: &lighter::Error) {
        self.stream_error = Some(error.to_string());
        for account in self.accounts.values_mut() {
            account.interrupt();
        }
        self.drop_stale_jobs();
        self.resync_all();
    }

    fn on_reply(&mut self, reply: Reply) {
        let (id, next) = match reply {
            Reply::Accounts { address, accounts } => return self.on_accounts(&address, accounts),
            Reply::Trades { account, run, page } => {
                let tracked = self.accounts.get_mut(&account);
                (account, tracked.and_then(|t| t.merge_trades(run, page)))
            }
            Reply::Funding { account, run, page } => {
                let tracked = self.accounts.get_mut(&account);
                (account, tracked.and_then(|t| t.merge_funding(run, page)))
            }
        };
        self.rest.queue.extend(next);
        self.publish(id, Update::Resync);
    }

    /// Adds newly found accounts and cross-checks the known ones. Never removes any,
    /// since a short list does not prove an account is gone.
    fn on_accounts(&mut self, address: &str, accounts: Vec<lighter::Account>) {
        let Some(wallet) = self.wallets.get_mut(address) else {
            return; // Unsubscribed while the request ran.
        };
        wallet.resolved = true;
        wallet.error = None;
        // Counted from the answer: the request may have waited in the queue for minutes.
        wallet.due = Instant::now() + RECONCILE_AFTER;
        let mut live = Vec::new();
        for account in accounts {
            let id = account.account_index;
            if let Some(tracked) = self.accounts.get_mut(&id) {
                tracked.refresh(account);
                live.extend(tracked.live.then_some(id));
            } else if self.accounts.len() < MAX_ACCOUNTS {
                let tracked = TrackedAccount::new(address.to_owned(), account);
                self.accounts.insert(id, tracked);
                self.stream.subscribe(id);
                wallet.omitted.retain(|omitted| *omitted != id);
            } else if !wallet.omitted.contains(&id) {
                // Stays listed until admitted: a short answer does not prove it is gone.
                wallet.omitted.push(id);
            }
        }
        // No watchers is fine.
        let _ = wallet.updates.send(Arc::new(Update::Resync));
        for id in live {
            self.backfill(id);
        }
    }

    /// Tells the wallet why its data is late. Reconciliation does the retrying:
    /// soon after an outage, at the usual time when Lighter refused the request.
    fn on_failure(&mut self, job: &Job, error: &lighter::Error) {
        let wallet = match job {
            Job::Discover { address } => self.wallets.get_mut(address),
            Job::Trades { account, .. } | Job::Funding { account, .. } => {
                owner(&mut self.wallets, &self.accounts, *account)
            }
        };
        let Some(wallet) = wallet else { return };
        wallet.error = Some(error.to_string());
        if !is_rejection(error) {
            wallet.due = Instant::now();
        }
        let _ = wallet.updates.send(Arc::new(Update::Resync));
    }

    /// Asks again for accounts Lighter never confirmed, or replaces a link that confirmed none.
    fn check_acknowledgements(&mut self) {
        let accounts = self.accounts.iter();
        let overdue: Vec<i64> = accounts
            .filter(|(_, a)| !(a.live && a.stats_live))
            .filter(|(id, _)| self.stream.waited(**id).is_some_and(|w| w >= ACK_TIMEOUT))
            .map(|(id, _)| *id)
            .collect();
        if overdue.is_empty() {
            return;
        }
        if self.accounts.values().any(|a| a.live) {
            for id in overdue {
                // A confirmed user_stats channel rejects a second subscribe.
                self.stream.unsubscribe(id);
                self.stream.subscribe(id);
                if let Some(account) = self.accounts.get_mut(&id) {
                    account.interrupt();
                }
                self.publish(id, Update::Resync);
            }
            self.drop_stale_jobs();
        } else {
            self.stream.restart();
            self.on_stream_down(&lighter::Error::Closed(
                "subscriptions not acknowledged".into(),
            ));
        }
    }

    /// Retries every failed discovery that is due. One routine refresh waits until no history is queued.
    fn reconcile(&mut self) {
        let now = Instant::now();
        let idle = self.rest.is_idle();
        let wallets = self.wallets.iter_mut().filter(|(_, w)| w.due <= now);
        let (resolved, failed): (Vec<_>, Vec<_>) = wallets
            .filter(|(_, w)| w.resolved || w.error.is_some())
            .partition(|(_, w)| w.resolved);
        let routine = resolved
            .into_iter()
            .filter(|_| idle)
            .min_by_key(|(_, w)| w.due);
        for (address, wallet) in failed.into_iter().chain(routine) {
            wallet.due = now + RECONCILE_AFTER;
            self.rest.discover(address.clone());
        }
    }

    fn backfill(&mut self, id: i64) {
        if let Some(account) = self.accounts.get_mut(&id) {
            self.runs += 1;
            let jobs = account.backfill(self.runs);
            self.drop_stale_jobs();
            self.rest.queue.extend(jobs);
        }
    }

    fn drop_stale_jobs(&mut self) {
        let (wallets, accounts) = (&self.wallets, &self.accounts);
        self.rest.retain(|job| is_current(wallets, accounts, job));
    }

    fn publish(&mut self, account: i64, update: Update) {
        if let Some(wallet) = owner(&mut self.wallets, &self.accounts, account) {
            let _ = wallet.updates.send(Arc::new(update));
        }
    }

    fn resync_all(&self) {
        for wallet in self.wallets.values() {
            let _ = wallet.updates.send(Arc::new(Update::Resync));
        }
    }
}

fn owner<'a>(
    wallets: &'a mut HashMap<String, Subscription>,
    accounts: &HashMap<i64, TrackedAccount>,
    account: i64,
) -> Option<&'a mut Subscription> {
    wallets.get_mut(&accounts.get(&account)?.wallet)
}

/// False once the wallet, the account or the backfill that wanted the job is gone.
fn is_current(
    wallets: &HashMap<String, Subscription>,
    accounts: &HashMap<i64, TrackedAccount>,
    job: &Job,
) -> bool {
    match job {
        Job::Discover { address } => wallets.contains_key(address),
        Job::Trades { account, run, .. } => accounts
            .get(account)
            .is_some_and(|a| a.trades.run() == *run),
        Job::Funding { account, run, .. } => accounts
            .get(account)
            .is_some_and(|a| a.funding.run() == *run),
    }
}
