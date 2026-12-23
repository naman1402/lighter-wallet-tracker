use std::collections::VecDeque;
use std::future::pending;
use std::time::Duration;

use tokio::time::{Interval, MissedTickBehavior, interval};

use super::stream::{BoxFuture, backoff};
use crate::core::trading_accounts;
use crate::data::lighter::{Account, Client, Error, Page, PositionFunding, Trade};

/// Half of Lighter's 60 requests per minute and IP. The rest is left for
/// on-demand queries and WebSocket handshakes, which count too.
const REQUEST_EVERY: Duration = Duration::from_secs(2);

/// One paced request. `run` ties a page to the backfill that asked for it.
#[derive(Debug, Clone)]
pub(super) enum Job {
    // shortcut: a wallet with more than one page of accounts fetches them back to back, pace them if those appear
    Discover {
        address: String,
    },
    Trades {
        account: i64,
        run: u64,
        cursor: Option<String>,
    },
    Funding {
        account: i64,
        run: u64,
        cursor: Option<String>,
    },
}

pub(super) enum Reply {
    Accounts {
        address: String,
        accounts: Vec<Account>,
    },
    Trades {
        account: i64,
        run: u64,
        page: Page<Trade>,
    },
    Funding {
        account: i64,
        run: u64,
        page: Page<PositionFunding>,
    },
}

impl Job {
    async fn run(self, client: Client) -> Result<Reply, (Self, Error)> {
        let reply = match &self {
            Self::Discover { address } => {
                let accounts = trading_accounts(&client, address).await;
                accounts.map(|accounts| Reply::Accounts {
                    address: address.clone(),
                    accounts,
                })
            }
            &Self::Trades {
                account,
                run,
                ref cursor,
            } => {
                let page = client.trades(account, cursor.as_deref()).await;
                page.map(|page| Reply::Trades { account, run, page })
            }
            &Self::Funding {
                account,
                run,
                ref cursor,
            } => {
                let page = client.position_funding(account, cursor.as_deref()).await;
                page.map(|page| Reply::Funding { account, run, page })
            }
        };
        reply.map_err(|error| (self, error))
    }
}

type Request = (Job, BoxFuture<Result<Reply, (Job, Error)>>);

/// Runs queued requests one at a time at a fixed pace.
pub(super) struct Rest {
    client: Client,
    pub queue: VecDeque<Job>,
    request: Option<Request>,
    pace: Interval,
    failures: u32,
}

impl Rest {
    pub fn new(client: Client) -> Self {
        let mut pace = interval(REQUEST_EVERY);
        pace.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Self {
            client,
            queue: VecDeque::new(),
            request: None,
            pace,
            failures: 0,
        }
    }

    /// Queues a discovery behind other discoveries and ahead of history, so a new wallet
    /// shows up quickly and a failing one cannot starve the rest. One per address at a time,
    /// so retries cannot pile up during an outage.
    pub fn discover(&mut self, address: String) {
        let in_flight = self.request.as_ref().map(|(job, _)| job);
        let is_same =
            |job: &Job| matches!(job, Job::Discover { address: other } if *other == address);
        if self.queue.iter().chain(in_flight).any(is_same) {
            return;
        }
        let discoveries = self.queue.iter();
        let at = discoveries
            .take_while(|job| matches!(job, Job::Discover { .. }))
            .count();
        self.queue.insert(at, Job::Discover { address });
    }

    /// No history is queued or in flight. Discoveries do not count, or failing ones
    /// would keep routine refreshes out for good.
    pub fn is_idle(&self) -> bool {
        let in_flight = self.request.as_ref().map(|(job, _)| job);
        let mut jobs = self.queue.iter().chain(in_flight);
        jobs.all(|job| matches!(job, Job::Discover { .. }))
    }

    /// Cancel stale work, including discovery still in flight during unsubscribe.
    pub fn retain(&mut self, current: impl Fn(&Job) -> bool) {
        self.queue.retain(&current);
        if self.request.as_ref().is_some_and(|(job, _)| !current(job)) {
            self.request = None;
        }
    }

    /// The next finished request. Failed ones are not retried here.
    /// Cancel safe: a request in flight stays in `self`.
    pub async fn next(&mut self) -> Result<Reply, (Job, Error)> {
        loop {
            if let Some((_, request)) = &mut self.request {
                let result = request.await;
                self.request = None;
                match &result {
                    Err((_, error)) if !is_rejection(error) => self.pause(),
                    _ => self.failures = 0,
                }
                return result;
            }
            if self.queue.is_empty() {
                return pending().await;
            }
            self.pace.tick().await;
            if let Some(job) = self.queue.pop_front() {
                let request = Box::pin(job.clone().run(self.client.clone()));
                self.request = Some((job, request));
            }
        }
    }

    /// Slows every request down, since rate limits and outages are shared.
    fn pause(&mut self) {
        self.failures += 1;
        let pause = backoff(self.failures).max(REQUEST_EVERY);
        self.pace.reset_after(pause);
    }
}

/// Lighter answered and refused this very request, e.g. for an unknown account,
/// so other requests are fine and an early retry is pointless.
pub(super) fn is_rejection(error: &Error) -> bool {
    match error {
        Error::Api { code, .. } => (20_000..23_000).contains(code),
        Error::Decode(_) => true,
        _ => false,
    }
}
