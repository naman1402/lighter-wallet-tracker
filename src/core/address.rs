use crate::data::lighter::{Account, Client, Error};

/// Canonical key for wallet lookup and subscription identity.
pub fn normalize_address(address: &str) -> Option<String> {
    let hex = address
        .strip_prefix("0x")
        .or_else(|| address.strip_prefix("0X"))?;
    (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| address.to_ascii_lowercase())
}

/// Resolve a validated wallet, excluding pools and accounts owned by other addresses.
pub async fn trading_accounts(client: &Client, address: &str) -> Result<Vec<Account>, Error> {
    let mut accounts = match client.accounts_by_l1_address(address).await {
        Err(Error::Api { code: 21100, .. }) => return Ok(Vec::new()),
        result => result?,
    };
    accounts.retain(|a| a.account_type <= 1 && a.l1_address.eq_ignore_ascii_case(address));
    accounts.sort_unstable_by_key(|a| a.account_index);
    accounts.dedup_by_key(|a| a.account_index);
    Ok(accounts)
}
