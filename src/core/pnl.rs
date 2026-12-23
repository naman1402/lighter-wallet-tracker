use std::collections::BTreeMap;

use rust_decimal::Decimal;

use crate::data::lighter::{Client, Error, PnlPoint, Resolution};

/// Lighter stamps the live point when it answers, so with `end` set to now it lands just past `end`.
const LIVE_SLACK: i64 = 60;

/// Trading result of a period in USDC. Transfers, staking and pools are not in it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PnlChange {
    /// Change in cumulative perp trading PnL.
    pub perp: Decimal,
    /// Change in cumulative spot trading PnL.
    pub spot: Decimal,
    /// Perp and spot volume. A trade inside the wallet counts for both accounts.
    pub volume: Decimal,
}

impl PnlChange {
    /// Change from the first to the last point of one account. `None` with fewer than two points,
    /// because the change is then unknown rather than zero.
    pub fn of(points: &[PnlPoint]) -> Option<Self> {
        let [first, rest @ ..] = points else {
            return None;
        };
        let last = rest.last()?;
        Some(Self {
            perp: last.trade_pnl - first.trade_pnl,
            spot: last.trade_spot_pnl - first.trade_spot_pnl,
            // A point's volume covers the time since the point before it.
            volume: rest.iter().map(|p| p.volume).sum(),
        })
    }
}

/// Trading PnL of a wallet over a period.
#[derive(Debug, Clone)]
pub struct WalletPnl {
    /// Lighter's points by account index, clipped to the period. Empty means no data, not zero PnL.
    pub accounts: BTreeMap<i64, Vec<PnlPoint>>,
    /// Sum of the accounts: cumulative PnL, and the volume since the previous point.
    /// An account counts from its first point on. Times it lacks after that are left out.
    pub chart: Vec<PnlPoint>,
    /// Sum of each account's [`PnlChange::of`]. `None` if unknown for all of them. An account
    /// opened inside the period has no baseline, so its PnL before its first point is left out.
    pub change: Option<PnlChange>,
    /// Every account covers the baseline through `end`, without missing intervals. A past
    /// period has to end on a bucket boundary for that. A partial result can omit PnL or volume.
    pub complete: bool,
}

impl WalletPnl {
    /// Combines charts of one `resolution` by account index, each oldest first. The period
    /// begins with the bucket at or before `start`, which is the baseline for `change`.
    pub fn new(
        mut accounts: BTreeMap<i64, Vec<PnlPoint>>,
        resolution: Resolution,
        start: i64,
        end: i64,
    ) -> Self {
        let bucket = bucket_seconds(resolution);
        let baseline = start - start % bucket;
        let final_bucket = end - end % bucket;
        let is_live = |t: i64| t % bucket != 0;
        // A period ending on a boundary has its own point there. Anything later is the next bucket's trading.
        let slack = if end == final_bucket { 0 } else { LIVE_SLACK };
        for points in accounts.values_mut() {
            points.retain(|p| {
                let t = p.timestamp;
                // Lighter appends the live point even to a period that ended long ago.
                t >= baseline && (t <= end || (is_live(t) && t <= end.saturating_add(slack)))
            });
        }
        // Each account's live point is stamped seconds apart, so give them all the latest time.
        let times = accounts.values().flatten().map(|p| p.timestamp);
        let live = times.filter(|&t| is_live(t)).max();
        let align = |p: &PnlPoint| live.filter(|_| is_live(p.timestamp)).unwrap_or(p.timestamp);

        let chart = sum_charts(&accounts, align);
        // Judged on each account's own last point, so a fresh account cannot vouch for a stale one.
        let reaches_end = |t: i64| match live {
            Some(_) => is_live(t) && t.saturating_add(LIVE_SLACK) >= end,
            None => t == end,
        };
        let complete = !accounts.is_empty()
            && accounts.values().all(|points| {
                points.len() >= 2
                    && points[0].timestamp == baseline
                    && points.last().is_some_and(|p| reaches_end(p.timestamp))
                    && points
                        .windows(2)
                        .all(|pair| (1..=bucket).contains(&(pair[1].timestamp - pair[0].timestamp)))
            });
        let changes = accounts.values().filter_map(|points| PnlChange::of(points));
        let change = changes.reduce(|a, b| PnlChange {
            perp: a.perp + b.perp,
            spot: a.spot + b.spot,
            volume: a.volume + b.volume,
        });
        Self {
            accounts,
            chart,
            change,
            complete,
        }
    }
}

/// Trading PnL of the given accounts between `start` and `end` in Unix seconds, up to the live
/// point if `end` is now. Costs one request per account.
pub async fn wallet_pnl(
    client: &Client,
    accounts: &[i64],
    resolution: Resolution,
    start: i64,
    end: i64,
) -> Result<WalletPnl, Error> {
    if start < 0 || end < start {
        return Err(Error::InvalidTimeRange);
    }
    let baseline = start - start % bucket_seconds(resolution);
    let mut charts = BTreeMap::new();
    for &account in accounts {
        let points = client.pnl(account, resolution, baseline, end).await?;
        charts.insert(account, points);
    }
    Ok(WalletPnl::new(charts, resolution, start, end))
}

fn bucket_seconds(resolution: Resolution) -> i64 {
    match resolution {
        Resolution::Hour => 3_600,
        Resolution::Day => 86_400,
    }
}

fn sum_charts(
    accounts: &BTreeMap<i64, Vec<PnlPoint>>,
    align: impl Fn(&PnlPoint) -> i64,
) -> Vec<PnlPoint> {
    let mut sums: BTreeMap<i64, (PnlPoint, usize)> = BTreeMap::new();
    for point in accounts.values().flatten() {
        let (sum, count) = sums.entry(align(point)).or_default();
        *count += 1;
        sum.trade_pnl += point.trade_pnl;
        sum.trade_spot_pnl += point.trade_spot_pnl;
        sum.volume += point.volume;
    }
    let first_points = accounts.values().filter_map(|points| points.first());
    let starts: Vec<i64> = first_points.map(&align).collect();
    let mut chart = Vec::with_capacity(sums.len());
    let mut volume = Decimal::ZERO;
    for (timestamp, (mut sum, count)) in sums {
        volume += sum.volume;
        // Without one of the running accounts, the cumulative sum would show a false jump.
        if count == starts.iter().filter(|&&s| s <= timestamp).count() {
            sum.timestamp = timestamp;
            sum.volume = std::mem::take(&mut volume);
            chart.push(sum);
        }
    }
    chart
}
