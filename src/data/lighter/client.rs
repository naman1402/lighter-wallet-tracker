use std::time::Duration;

use serde::de::DeserializeOwned;

use super::Error;
use super::types::{Account, Page, PnlPoint, PositionFunding, ResultCode, Trade};

/// Largest page Lighter serves for trades and funding.
const LIMIT: &str = "100";
const TIMEOUT: Duration = Duration::from_secs(30);

/// PnL chart bucket. Lighter serves hourly points for about the last 10 days only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Hour,
    Day,
}

impl Resolution {
    fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::Day => "1d",
        }
    }

    fn seconds(self) -> i64 {
        match self {
            Self::Hour => 3_600,
            Self::Day => 86_400,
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
        // Lighter's CDN answers 403 to requests without a User-Agent.
        let http = reqwest::Client::builder()
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ))
            .timeout(TIMEOUT)
            .build()?;
        let base = format!("{}/api/v1/", host.trim_end_matches('/'));
        Ok(Self { http, base })
    }

    /// The main account and every subaccount of an L1 address, across all pages.
    pub async fn accounts_by_l1_address(&self, address: &str) -> Result<Vec<Account>, Error> {
        let mut accounts = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut query = vec![("by", "l1_address"), ("value", address)];
            query.extend(cursor.as_deref().map(|c| ("cursor", c)));
            let page: Page<Account> = self.get("account", &query).await?;
            accounts.extend(page.items);
            // A repeated cursor would loop forever, so treat it as the end.
            match page.next_cursor {
                Some(next) if cursor.as_ref() != Some(&next) => cursor = Some(next),
                _ => return Ok(accounts),
            }
        }
    }

    /// One account with its positions and assets.
    pub async fn account(&self, index: i64) -> Result<Account, Error> {
        let index = index.to_string();
        let page: Page<Account> = self
            .get("account", &[("by", "index"), ("value", &index)])
            .await?;
        page.items
            .into_iter()
            .next()
            .ok_or_else(|| Error::Decode(serde::de::Error::custom("empty account list")))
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
        let count_back = ((end - start) / resolution.seconds() + 1).to_string();
        let (start, end) = (start.to_string(), end.to_string());
        let query = [
            ("by", "index"),
            ("value", index.as_str()),
            ("resolution", resolution.as_str()),
            ("start_timestamp", start.as_str()),
            ("end_timestamp", end.as_str()),
            ("count_back", count_back.as_str()),
            ("ignore_transfers", "false"),
        ];
        Ok(self.get("pnl", &query).await?.items)
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Page<T>, Error> {
        let response = self
            .http
            .get(format!("{}{path}", self.base))
            .query(query)
            .send()
            .await?;
        let status = response.status();
        let body = response.bytes().await?;
        if !status.is_success() {
            return Err(match serde_json::from_slice::<ResultCode>(&body) {
                Ok(err) => Error::Api {
                    code: err.code,
                    message: err.message,
                },
                Err(_) => Error::Status {
                    status: status.as_u16(),
                    body: String::from_utf8_lossy(&body).into_owned(),
                },
            });
        }
        let mut page: Page<T> = serde_json::from_slice(&body)?;
        if let Some(code) = page.code.filter(|&code| code != 200) {
            return Err(Error::Api {
                code,
                message: page.message,
            });
        }
        page.next_cursor = page.next_cursor.filter(|cursor| !cursor.is_empty());
        Ok(page)
    }
}
