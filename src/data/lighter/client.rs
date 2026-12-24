use std::collections::HashSet;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::types::{Account, Page, PnlPoint, PositionFunding, ResultCode, Trade};
use super::{Error, Leaderboard, LeaderboardQuery};

/// Largest page Lighter serves for trades and funding.
const LIMIT: &str = "100";
const TIMEOUT: Duration = Duration::from_secs(30);

/// PnL chart bucket. Lighter serves hourly points for about the last 10 days only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Resolution {
    /// One point per hour.
    #[serde(rename = "1h")]
    Hour,
    /// One point per UTC day.
    #[serde(rename = "1d")]
    Day,
}

impl Resolution {
    fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::Day => "1d",
        }
    }
}

/// Read-only Lighter Core REST client. Cheap to clone; no auth.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
}

impl Client {
    /// `host` is e.g. [`MAINNET_API`](super::MAINNET_API).
    pub fn new(host: &str) -> Result<Self, Error> {
        let http = reqwest::Client::builder()
            .user_agent(super::AGENT)
            .timeout(TIMEOUT)
            .build()?;
        let base = format!("{}/api/v1/", host.trim_end_matches('/'));
        Ok(Self { http, base })
    }

    /// The main account and every subaccount of an L1 address, across all pages.
    /// Empty when Lighter does not know the address.
    pub async fn accounts_by_l1_address(&self, address: &str) -> Result<Vec<Account>, Error> {
        let mut accounts = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = HashSet::new();
        loop {
            let mut query = vec![("by", "l1_address"), ("value", address)];
            query.extend(cursor.as_deref().map(|c| ("cursor", c)));
            let page: Page<Account> = match self.get("account", &query).await {
                // Only the first page can say the address is unknown. Later it is a failed page.
                Err(Error::Api { code: 21100, .. }) if cursor.is_none() => return Ok(accounts),
                page => page?,
            };
            accounts.extend(page.items);
            let Some(next) = page.next_cursor else {
                return Ok(accounts);
            };
            if !seen.insert(next.clone()) {
                return Err(Error::Decode(serde::de::Error::custom(
                    "repeated account cursor",
                )));
            }
            cursor = Some(next);
        }
    }

    /// Perp and spot fills of an account, newest trade ID first.
    pub async fn trades(
        &self,
        account_index: i64,
        cursor: Option<&str>,
    ) -> Result<Page<Trade>, Error> {
        let index = account_index.to_string();
        let mut query = vec![
            ("account_index", index.as_str()),
            ("market_type", "perp,spot"),
            ("sort_by", "trade_id"),
            ("limit", LIMIT),
        ];
        query.extend(cursor.map(|c| ("cursor", c)));
        self.get("trades", &query).await
    }

    /// Funding payments of an account, newest first.
    pub async fn position_funding(
        &self,
        account_index: i64,
        cursor: Option<&str>,
    ) -> Result<Page<PositionFunding>, Error> {
        let index = account_index.to_string();
        let mut query = vec![("account_index", index.as_str()), ("limit", LIMIT)];
        query.extend(cursor.map(|c| ("cursor", c)));
        self.get("positionFunding", &query).await
    }

    /// PnL chart between `start` and `end` in Unix seconds, with `ignore_transfers=false`.
    pub async fn pnl(
        &self,
        account_index: i64,
        resolution: Resolution,
        start: i64,
        end: i64,
    ) -> Result<Vec<PnlPoint>, Error> {
        let index = account_index.to_string();
        if start < 0 || end < start {
            return Err(Error::InvalidTimeRange);
        }
        let (start, end) = (start.to_string(), end.to_string());
        let query = [
            ("by", "index"),
            ("value", index.as_str()),
            ("resolution", resolution.as_str()),
            ("start_timestamp", start.as_str()),
            ("end_timestamp", end.as_str()),
            ("count_back", "0"), // Required even when the explicit range takes precedence.
            ("ignore_transfers", "false"),
        ];
        Ok(self.get("pnl", &query).await?.items)
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Page<T>, Error> {
        let mut page: Page<T> = self.request(path, &query).await?;
        page.next_cursor = page.next_cursor.filter(|cursor| !cursor.is_empty());
        Ok(page)
    }

    /// Top ten wallets by the chosen metric. No subscription is created.
    pub async fn pnl_leaderboard(&self, query: LeaderboardQuery) -> Result<Leaderboard, Error> {
        self.request("pnlLeaderboard?limit=10&sort_dir=desc", &query)
            .await
    }

    async fn request<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &impl serde::Serialize,
    ) -> Result<T, Error> {
        let response = self
            .http
            .get(format!("{}{path}", self.base))
            .query(query)
            .send()
            .await?;
        let status = response.status();
        let body = response.bytes().await?;
        let result = match serde_json::from_slice::<ResultCode>(&body) {
            Ok(result) => result,
            Err(_) if !status.is_success() => {
                return Err(Error::Status {
                    status: status.as_u16(),
                    body: String::from_utf8_lossy(&body[..body.len().min(512)]).into_owned(),
                });
            }
            Err(err) => return Err(err.into()),
        };
        if !status.is_success() || result.code != 200 {
            return Err(Error::Api {
                code: result.code,
                message: result.message,
            });
        }
        Ok(serde_json::from_slice(&body)?)
    }
}
