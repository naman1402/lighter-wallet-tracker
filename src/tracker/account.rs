use super::history::History;
use super::rest::Job;
use crate::core::is_trading_fill;
use crate::data::lighter::{Account, AccountAll, Page, PositionFunding, Trade, UserStats};

/// One trading account of a wallet, never merged with its siblings.
#[derive(Debug, Clone)]
pub struct TrackedAccount {
    /// REST account with positions, assets and margin figures updated from the stream.
    /// Raw: positions include closed ones of size zero, which [`Portfolio::new`](crate::core::Portfolio::new) drops.
    pub account: Account,
    /// Latest margin figures from the stream. `None` until the first ones arrive.
    pub stats: Option<UserStats>,
    /// Positions, assets, fills and funding are streaming; otherwise they are last known.
    pub live: bool,
    /// `stats` is streaming; otherwise it is last known.
    pub stats_live: bool,
    /// Perp and spot fills by trade ID.
    pub trades: History<Trade>,
    /// Funding payments by funding ID.
    pub funding: History<PositionFunding>,
    /// Normalized address of the owner.
    pub(super) wallet: String,
}

impl TrackedAccount {
    pub(super) fn new(wallet: String, account: Account) -> Self {
        Self {
            account,
            stats: None,
            live: false,
            stats_live: false,
            trades: History::new(),
            funding: History::new(),
            wallet,
        }
    }

    /// Takes a REST record without letting it overwrite a newer streamed portfolio.
    pub(super) fn refresh(&mut self, mut account: Account) {
        if self.live || self.account.transaction_time > account.transaction_time {
            account.positions = std::mem::take(&mut self.account.positions);
            account.assets = std::mem::take(&mut self.account.assets);
            account.transaction_time = self.account.transaction_time;
        }
        if self.stats_live
            && let Some(stats) = &self.stats
        {
            update_balances(&mut account, stats);
        }
        self.account = account;
    }

    /// Applies a stream message and reduces it to the fills and funding not seen before.
    pub(super) fn apply(&mut self, snapshot: bool, mut data: AccountAll) -> AccountAll {
        let id = self.account.account_index;
        for fills in data.trades.values_mut() {
            fills.retain(|fill| is_trading_fill(id, fill));
        }
        if snapshot {
            self.live = true;
            self.account.positions.clear();
            if data.assets.is_some() {
                self.account.assets.clear();
            }
            let fills = data.trades.values().flatten();
            let newest = fills.map(|fill| fill.trade_id).max();
            self.trades.resume(newest);
            let payments = data.funding_histories.values().flatten();
            let newest_payment = payments.map(|p| p.funding_id).max();
            self.funding.resume(newest_payment);
            // A quiet market's last entry can be far older than the rest; nothing proves the range between.
            let floor = self.trades.oldest().or(newest);
            for fills in data.trades.values_mut() {
                fills.retain(|fill| Some(fill.trade_id) >= floor);
            }
            let floor = self.funding.oldest().or(newest_payment);
            for payments in data.funding_histories.values_mut() {
                payments.retain(|p| Some(p.funding_id) >= floor);
            }
        }
        for position in data.positions.values() {
            upsert(&mut self.account.positions, position, |held| {
                held.market_id == position.market_id
            });
        }
        for asset in data.assets.iter().flat_map(|assets| assets.values()) {
            upsert(&mut self.account.assets, asset, |held| {
                held.asset_id == asset.asset_id
            });
        }
        self.account.transaction_time = data.transaction_time.or(self.account.transaction_time);
        data.trades.retain(|_, fills| {
            fills.retain(|fill| self.trades.insert(fill.trade_id, fill.clone()));
            !fills.is_empty()
        });
        data.funding_histories.retain(|_, payments| {
            payments.retain(|p| self.funding.insert(p.funding_id, p.clone()));
            !payments.is_empty()
        });
        data
    }

    pub(super) fn apply_stats(&mut self, snapshot: bool, stats: UserStats) {
        self.stats_live |= snapshot;
        update_balances(&mut self.account, &stats);
        self.stats = Some(stats);
    }

    /// The stream broke: keep the last known state and stop vouching for it.
    pub(super) fn interrupt(&mut self) {
        if self.live {
            self.trades.interrupt();
            self.funding.interrupt();
        }
        self.live = false;
        self.stats_live = false;
    }

    /// Starts a backfill and returns its first request for each history.
    pub(super) fn backfill(&mut self, run: u64) -> [Job; 2] {
        self.trades.begin(run);
        self.funding.begin(run);
        let account = self.account.account_index;
        let cursor = None;
        [
            Job::Trades {
                account,
                run,
                cursor: cursor.clone(),
            },
            Job::Funding {
                account,
                run,
                cursor,
            },
        ]
    }

    /// Merges a page of fills and returns the request for the next one, if needed.
    pub(super) fn merge_trades(&mut self, run: u64, page: Page<Trade>) -> Option<Job> {
        let account = self.account.account_index;
        let fills = page.items.into_iter();
        let fills = fills
            .filter(|fill| is_trading_fill(account, fill))
            .map(|fill| (fill.trade_id, fill))
            .collect();
        let cursor = self.trades.merge_page(run, fills, page.next_cursor)?;
        Some(Job::Trades {
            account,
            run,
            cursor: Some(cursor),
        })
    }

    /// Merges a page of funding and returns the request for the next one, if needed.
    pub(super) fn merge_funding(&mut self, run: u64, page: Page<PositionFunding>) -> Option<Job> {
        let payments = page.items.into_iter();
        let payments = payments.map(|p| (p.funding_id, p)).collect();
        let cursor = self.funding.merge_page(run, payments, page.next_cursor)?;
        Some(Job::Funding {
            account: self.account.account_index,
            run,
            cursor: Some(cursor),
        })
    }
}

fn upsert<T: Clone>(items: &mut Vec<T>, item: &T, same: impl Fn(&T) -> bool) {
    match items.iter_mut().find(|held| same(held)) {
        Some(held) => held.clone_from(item),
        None => items.push(item.clone()),
    }
}

fn update_balances(account: &mut Account, stats: &UserStats) {
    account.total_asset_value = stats.portfolio_value;
    account.available_balance = stats.available_balance;
    account.account_trading_mode = stats.account_trading_mode;
    if let Some(cross) = &stats.cross_stats {
        account.collateral = cross.collateral;
        account.cross_asset_value = cross.portfolio_value;
    }
}
