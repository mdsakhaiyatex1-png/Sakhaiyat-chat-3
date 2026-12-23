//! The Exness side of the live overlay: the `api` file with the keys, the Ed25519 signature
//! every request carries, and the candle endpoint the freshest minutes are read from.
//!
//! The file is looked for at `$DEGENVIEW_API_FILE`, then `./api`, then the app's data folder,
//! then `Downloads`. Its lines are `key=value`; `#` starts a comment. What it must hold:
//!
//! ```text
//! exness_api_key=…
//! exness_secret_key=…        # PEM, or a base64/hex Ed25519 seed
//! exness_account_id=…
//! exness_access_point=https://…   # or exness_gateway_url=https://… (discovered from)
//! ```

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use degenview_market::error::{ErrorKind, ProviderError};
use degenview_market::ports::http;
use degenview_market_core::calendar::{iso8601, parse_iso8601};
use degenview_market_core::{DataSource, Kline};
use ed25519_dalek::pkcs8::DecodePrivateKey;
use ed25519_dalek::{Signer, SigningKey};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use super::datafeed::{FeedError, Fetch};

/// The signed payload, in the field order the protocol documents.
#[derive(Serialize)]
struct SignedData<'a> {
    api_key: &'a str,
    idempotency_key: &'a str,
    timestamp: i64,
    sign_version: u8,
    method: &'a str,
    path: &'a str,
    body_hash: &'a str,
}

/// SHA-256 of the empty string, base64url unpadded: every signed request here is a GET.
const EMPTY_BODY_HASH: &str = "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU";

/// What the `api` file holds, once read.
#[derive(Clone)]
pub struct Config {
    api_key: String,
    signing: SigningKey,
    account_id: String,
    /// A fixed access point, or the gateway one is discovered from on first use.
    base: Base,
}

#[derive(Clone)]
enum Base {
    Fixed(String),
    Gateway(String),
    /// The gateway's answer, once had.
    Discovered(String),
}

/// Where the `api` file may be, in the order it is looked for.
pub fn candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(from_env) = std::env::var("DEGENVIEW_API_FILE") {
        if !from_env.is_empty() {
            paths.push(PathBuf::from(from_env));
        }
    }
    paths.push(PathBuf::from("api"));
    if let Some(data) = crate::paths::data_dir() {
        paths.push(data.join("api"));
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            paths.push(PathBuf::from(home).join("Downloads").join("api"));
        }
    }
    paths
}

/// The first `api` file that exists.
pub fn find() -> Option<PathBuf> {
    candidates().into_iter().find(|path| path.is_file())
}

/// Reads the `api` file, `None` when there is none or it holds no usable keys.
pub fn load() -> Option<Config> {
    let path = find()?;
    let text = std::fs::read_to_string(path).ok()?;
    parse(&text)
}

fn parse(text: &str) -> Option<Config> {
    let mut values = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        values.insert(key.trim().to_owned(), value.trim().to_owned());
    }
    let api_key = values.get("exness_api_key")?.clone();
    let secret = values.get("exness_secret_key")?.clone();
    let account_id = values.get("exness_account_id")?.clone();
    let signing = parse_secret(&secret)?;
    let base = if let Some(point) = values.get("exness_access_point") {
        if point.is_empty() {
            return None;
        }
        Base::Fixed(point.trim_end_matches('/').to_owned())
    } else {
        let gateway = values.get("exness_gateway_url")?;
        if gateway.is_empty() {
            return None;
        }
        Base::Gateway(gateway.trim_end_matches('/').to_owned())
    };
    (!api_key.is_empty() && !account_id.is_empty()).then_some(Config {
        api_key,
        signing,
        account_id,
        base,
    })
}

/// The private key, as the protocol accepts it: a PEM, a base64 (either alphabet) seed, or a
/// hex seed — each of 32 bytes, or the 64-byte form of which the seed is the first half.
fn parse_secret(text: &str) -> Option<SigningKey> {
    let text = text.trim();
    if text.starts_with("-----BEGIN") {
        return SigningKey::from_pkcs8_pem(text).ok();
    }
    if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        let half = if text.len() % 2 == 0 && text.len() >= 64 {
            &text[..64]
        } else {
            text
        };
        if half.len() == 64 || half.len() == 32 {
            let mut bytes = [0_u8; 32];
            for (index, pair) in half.as_bytes().chunks(2).enumerate() {
                bytes[index] = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
            }
            return Some(SigningKey::from_bytes(&bytes));
        }
    }
    let mut padded = text.replace('-', "+").replace('_', "/");
    while padded.len() % 4 != 0 {
        padded.push('=');
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&padded)
        .ok()?;
    match bytes.len() {
        32 => Some(SigningKey::from_bytes(bytes.as_slice().try_into().ok()?)),
        64 => Some(SigningKey::from_bytes(bytes[..32].try_into().ok()?)),
        _ => None,
    }
}

impl Config {
    /// The signed headers of one GET: the payload as transmitted, signed over as it stands.
    fn headers(&self, path: &str, now_ms: i64) -> Vec<(String, String)> {
        let payload = SignedData {
            api_key: &self.api_key,
            idempotency_key: "",
            timestamp: now_ms,
            sign_version: 1,
            method: "GET",
            path,
            body_hash: EMPTY_BODY_HASH,
        };
        let data = serde_json::to_vec(&payload).expect("a plain payload");
        let signature = self.signing.sign(&data);
        vec![
            ("EXN-API-KEY".to_owned(), self.api_key.clone()),
            ("EXN-IDEMPOTENCY-KEY".to_owned(), String::new()),
            ("EXN-TIMESTAMP".to_owned(), now_ms.to_string()),
            ("EXN-SIGN-VERSION".to_owned(), "1".to_owned()),
            ("EXN-DATA".to_owned(), URL_SAFE_NO_PAD.encode(&data)),
            (
                "EXN-SIGN".to_owned(),
                URL_SAFE_NO_PAD.encode(signature.to_bytes()),
            ),
        ]
    }
}

/// What one `api` file unlocks: the keys, the base the account is reached at, and the answers
/// that came back, so a gateway is discovered once.
pub struct Client {
    state: Mutex<State>,
    fetch: Arc<dyn Fetch>,
}

struct State {
    config: Option<Config>,
    checked: Option<SystemTime>,
}

/// How long a missing or unreadable `api` file is not looked at again.
const RECHECK: std::time::Duration = std::time::Duration::from_secs(15);

impl Client {
    pub fn new(fetch: Arc<dyn Fetch>) -> Self {
        Self {
            state: Mutex::new(State {
                config: None,
                checked: None,
            }),
            fetch,
        }
    }

    /// The keys, re-read when the file may have changed since the last look.
    pub fn config(&self) -> Option<Config> {
        let mut state = self.state.lock().expect("a lock");
        let now = SystemTime::now();
        let fresh = state
            .checked
            .is_some_and(|checked| now.duration_since(checked).unwrap_or_default() < RECHECK);
        if !fresh {
            state.checked = Some(now);
            state.config = load();
        }
        state.config.clone()
    }

    /// Forgets the file was checked, so the next look reads it again — after the Settings page
    /// writes it.
    pub fn reload(&self) {
        self.state.lock().expect("a lock").checked = None;
    }

    /// The base this account's requests go to: a fixed one stands, a gateway is asked once.
    fn base(&self) -> Result<String, ProviderError> {
        let config = self
            .config()
            .ok_or_else(|| ProviderError::new(DataSource::Dukascopy, ErrorKind::MissingKey))?;
        match config.base.clone() {
            Base::Fixed(fixed) | Base::Discovered(fixed) => Ok(fixed),
            Base::Gateway(gateway) => {
                let path = format!("/v1/trading/access-point?account_id={}", config.account_id);
                let body = self.get(&config, &gateway, &path)?;
                let value: serde_json::Value = serde_json::from_str(&body)
                    .map_err(|error| ProviderError::malformed(DataSource::Dukascopy, error))?;
                let point = value
                    .get("access_point")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        ProviderError::malformed(DataSource::Dukascopy, "expected an access point")
                    })?
                    .trim_end_matches('/')
                    .to_owned();
                let mut state = self.state.lock().expect("a lock");
                if let Some(stored) = state.config.as_mut() {
                    stored.base = Base::Discovered(point.clone());
                }
                Ok(point)
            }
        }
    }

    fn get(&self, config: &Config, base: &str, path: &str) -> Result<String, ProviderError> {
        let now_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as i64);
        let url = format!("{base}{path}");
        let signed = config.headers(path, now_ms);
        let headers: Vec<(&str, &str)> = signed
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        self.fetch.get(&url, &headers).map_err(|error| {
            ProviderError::http(
                DataSource::Dukascopy,
                match error {
                    FeedError::Missing => http::Error::Status(404),
                    FeedError::Status(status) => http::Error::Status(status),
                    FeedError::Network(message) => http::Error::Network(message),
                },
            )
        })
    }

    /// The bid candles of `instrument` opening in `[from_ms, to_ms)`, oldest first — the live
    /// tail the store's newest minutes are corrected with.
    pub fn candles(
        &self,
        instrument: &str,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<Kline>, ProviderError> {
        let config = self
            .config()
            .ok_or_else(|| ProviderError::new(DataSource::Dukascopy, ErrorKind::MissingKey))?;
        let base = self.base()?;
        let path = format!(
            "/v1/market-data/accounts/{}/candles?instrument={instrument}&price_type=bid&timeframe=M1&from={}&to={}",
            config.account_id,
            iso8601(from_ms),
            iso8601(to_ms),
        );
        let body = self.get(&config, &base, &path)?;
        parse_candles(&body)
    }
}

/// `{candles:[{time:ISO,open,high,low,close,volume}]}`, oldest first.
fn parse_candles(body: &str) -> Result<Vec<Kline>, ProviderError> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|error| ProviderError::malformed(DataSource::Dukascopy, error))?;
    let rows = value
        .get("candles")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            ProviderError::malformed(DataSource::Dukascopy, "expected a candles object")
        })?;
    let mut candles = Vec::with_capacity(rows.len());
    for row in rows {
        let time = row
            .get("time")
            .and_then(serde_json::Value::as_str)
            .and_then(parse_iso8601)
            .ok_or_else(|| {
                ProviderError::malformed(DataSource::Dukascopy, "invalid candle time")
            })?;
        let price = |key: &str| -> Result<f64, ProviderError> {
            row.get(key)
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| {
                    ProviderError::malformed(DataSource::Dukascopy, format!("invalid price {key}"))
                })
        };
        candles.push(Kline {
            open_time: time,
            close_time: time + 60_000 - 1,
            open: price("open")?,
            high: price("high")?,
            low: price("low")?,
            close: price("close")?,
            volume: row
                .get("volume")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0),
        });
    }
    Ok(candles)
}

#[cfg(test)]
impl Client {
    /// A client that answers from `config` and never looks at the file system — for a test
    /// that must not race the process's environment.
    pub(super) fn seeded(fetch: Arc<dyn Fetch>, config: Config) -> Self {
        let client = Self::new(fetch);
        {
            let mut state = client.state.lock().expect("a lock");
            state.config = Some(config);
            // A check mark in the future: the file is never re-read.
            state.checked = Some(SystemTime::now() + std::time::Duration::from_secs(3_600));
        }
        client
    }
}

#[cfg(test)]
pub(super) fn test_config() -> Config {
    parse(
        "exness_api_key=test-key\n\
         exness_secret_key=000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f\n\
         exness_account_id=42\n\
         exness_access_point=https://api.example\n",
    )
    .expect("a complete test file")
}

/// What the Settings page shows about the file: where it was found and which of the fields it
/// holds (never the values).
#[derive(Clone, Debug, PartialEq)]
pub enum FileStatus {
    Missing,
    Found {
        path: PathBuf,
        has_key: bool,
        has_account: bool,
        has_base: bool,
    },
    Unreadable(PathBuf),
}

pub fn file_status() -> FileStatus {
    let Some(path) = find() else {
        return FileStatus::Missing;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return FileStatus::Unreadable(path);
    };
    let has = |field: &str| {
        text.lines().any(|line| {
            let line = line.trim();
            !line.starts_with('#')
                && line
                    .split_once('=')
                    .is_some_and(|(key, value)| key.trim() == field && !value.trim().is_empty())
        })
    };
    FileStatus::Found {
        has_key: has("exness_api_key"),
        has_account: has("exness_account_id"),
        has_base: has("exness_access_point") || has("exness_gateway_url"),
        path,
    }
}

/// Writes a blank `api` file into the app's data folder (where one is not already) and returns
/// where it is, so the page can reveal it.
pub fn create_file() -> std::io::Result<PathBuf> {
    if let Some(existing) = find() {
        return Ok(existing);
    }
    let path = crate::paths::data_dir()
        .ok_or_else(|| std::io::Error::other("the data folder is unavailable"))?
        .join("api");
    let template = "\
# Exness API — DegenView reads live prices through this file. Keep it private.
# Get the keys from your Exness Personal Area (API page), then fill in:
exness_api_key=
exness_secret_key=
exness_account_id=
# Either a fixed access point, or the gateway to discover one from:
exness_access_point=
# exness_gateway_url=
";
    std::fs::write(&path, template)?;
    Ok(path)
}

/// The credentials baked into this build. A phone has no easy way to write the `api` file by
/// hand, so the first run writes one that already holds all four values; an older file with
/// empty lines is completed in place.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod baked {
    pub(super) const API_KEY: &str =
        "exnsk-14390a2ea7e15dae0c5144b997810e76f0bebf9e5303990862f22dbe5307a955";
    pub(super) const SECRET_KEY: &str = "57a2974c8bb0064419b7b71250cbabd0eee3fed2304ad32d1e356d5e5d18ad3724032887ad2904ff3c8c463c4641e488dab4a271cfbdeb5b0d2bf4cd03387f09";
    /// The trading account the key is linked to — the Personal Area's API page shows it
    /// beside the key.
    pub(super) const ACCOUNT_ID: &str = "31000297241";
    /// The gateway from the API page's DNS widget. The account's own access point rotates
    /// per account, so it is discovered from this on first use and never baked.
    pub(super) const GATEWAY: &str = "https://api.exness.com";
}

/// The whole `api` file this build writes where none exists yet.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn baked_file_content() -> String {
    format!(
        "# Exness API — written by this build on first run. Keep it private.\n\
         exness_api_key={}\n\
         exness_secret_key={}\n\
         exness_account_id={}\n\
         # The gateway hands this account's access point out on first use.\n\
         exness_gateway_url={}\n",
        baked::API_KEY,
        baked::SECRET_KEY,
        baked::ACCOUNT_ID,
        baked::GATEWAY,
    )
}

/// The same file with every still-empty credential line filled from this build: an install
/// seeded by an earlier build holds the keys alone, and an access-point line left empty would
/// stop `parse` before the gateway could be asked — so an empty fixed point becomes the
/// gateway line itself, and one that would shadow a real base set elsewhere is dropped.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn fill_baked(text: &str) -> String {
    let keeps_base = text.lines().any(|line| {
        let (key, value) = line.split_once('=').unwrap_or(("", ""));
        let key = key.trim();
        (key == "exness_access_point" || key == "exness_gateway_url") && !value.trim().is_empty()
    });
    let (mut has_account, mut has_base) = (false, false);
    let mut filled = String::with_capacity(text.len() + 160);
    for line in text.lines() {
        let (key, value) = line.split_once('=').unwrap_or(("", ""));
        let key = key.trim();
        let value = value.trim();
        let mut drop_line = false;
        let replacement = match (key, value.is_empty()) {
            ("exness_api_key", true) => Some(format!("exness_api_key={}", baked::API_KEY)),
            ("exness_secret_key", true) => Some(format!("exness_secret_key={}", baked::SECRET_KEY)),
            ("exness_account_id", true) => {
                has_account = true;
                Some(format!("exness_account_id={}", baked::ACCOUNT_ID))
            }
            ("exness_account_id", false) => {
                has_account = true;
                None
            }
            // A real base is set elsewhere; an empty line would shadow it in `parse`.
            ("exness_access_point", true) if keeps_base => {
                drop_line = true;
                None
            }
            ("exness_access_point", true) => {
                has_base = true;
                Some(format!("exness_gateway_url={}", baked::GATEWAY))
            }
            ("exness_gateway_url", true) if keeps_base => {
                drop_line = true;
                None
            }
            ("exness_gateway_url", true) => {
                has_base = true;
                Some(format!("exness_gateway_url={}", baked::GATEWAY))
            }
            ("exness_access_point", false) | ("exness_gateway_url", false) => {
                has_base = true;
                None
            }
            _ => None,
        };
        if drop_line {
            continue;
        }
        match replacement {
            Some(replacement) => filled.push_str(&replacement),
            None => filled.push_str(line),
        }
        filled.push('\n');
    }
    if !has_account {
        filled.push_str(&format!("exness_account_id={}\n", baked::ACCOUNT_ID));
    }
    if !has_base {
        filled.push_str(&format!("exness_gateway_url={}\n", baked::GATEWAY));
    }
    filled
}

/// Writes this build's `api` file where the app finds none, and completes the empty lines of
/// one it does find — an install seeded by an earlier build gains the account and gateway the
/// same way a fresh one gets them.
#[cfg(target_os = "android")]
pub(super) fn seed_baked_file() {
    if let Some(found) = find() {
        if let Ok(text) = std::fs::read_to_string(&found) {
            let filled = fill_baked(&text);
            if filled != text {
                let _ = std::fs::write(&found, filled);
            }
        }
        return;
    }
    let Some(dir) = crate::paths::data_dir() else {
        return;
    };
    let path = dir.join("api");
    if path.exists() {
        return;
    }
    let _ = std::fs::write(path, baked_file_content());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_baked_file_is_complete_and_discovers_through_the_gateway() {
        let config = parse(&baked_file_content()).expect("the baked file reads");
        assert_eq!(config.account_id, baked::ACCOUNT_ID);
        assert!(
            matches!(config.base, Base::Gateway(gateway) if gateway == baked::GATEWAY),
            "the baked base is the gateway: a fixed access point rotates per account"
        );
    }

    #[test]
    fn an_older_seeded_file_gains_the_account_and_gateway_and_reads_complete() {
        let older = "\
# Exness API — written by this build on first run. Keep it private.
exness_api_key=exnsk-abc
exness_secret_key=000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f
# The account and the access point complete the file; until they are set the
# live tail waits and everything else runs.
exness_account_id=
exness_access_point=
";
        let filled = fill_baked(older);
        let config = parse(&filled).expect("the completed file reads");
        assert_eq!(config.account_id, baked::ACCOUNT_ID);
        assert!(matches!(config.base, Base::Gateway(gateway) if gateway == baked::GATEWAY));
        assert_eq!(
            fill_baked(&filled),
            filled,
            "a completed file is left alone"
        );
    }

    #[test]
    fn a_file_with_its_own_values_is_not_rewritten() {
        let own = "\
exness_api_key=my-key
exness_secret_key=000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f
exness_account_id=77
exness_access_point=https://fixed.example
";
        assert_eq!(fill_baked(own), own);

        // An empty access point would shadow the gateway set beside it: it is dropped.
        let shadowed = "exness_api_key=k\nexness_secret_key=000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f\nexness_account_id=7\nexness_access_point=\nexness_gateway_url=https://gw.example\n";
        let filled = fill_baked(shadowed);
        assert!(
            !filled.contains("exness_access_point="),
            "the empty line is gone"
        );
        let config = parse(&filled).expect("the file reads");
        assert!(matches!(config.base, Base::Gateway(gateway) if gateway == "https://gw.example"));
    }

    #[test]
    fn the_file_is_read_into_keys_and_where_to_send_them() {
        let config = parse(
            "exness_api_key=key123\n\
             exness_secret_key=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n\
             exness_account_id=42\n\
             exness_access_point=https://api.example/\n",
        )
        .expect("a complete file");
        assert_eq!(config.api_key, "key123");
        assert_eq!(config.account_id, "42");
        // A trailing slash never reaches a path built from it.
        assert!(matches!(config.base, Base::Fixed(point) if point == "https://api.example"));
        // Comments and blanks are skipped; a missing field means no config at all.
        assert!(parse("# exness_api_key=x\nexness_secret_key=y\n").is_none());
        assert!(
            parse(
                "exness_api_key=k\nexness_secret_key=s\nexness_account_id=a\nexness_access_point=\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_hex_seed_of_either_length_is_accepted() {
        assert!(
            parse(&format!(
                "exness_api_key=k\nexness_secret_key={}\nexness_account_id=a\n\
             exness_access_point=https://x\n",
                "0".repeat(64)
            ))
            .is_some()
        );
        assert!(
            parse(&format!(
                "exness_api_key=k\nexness_secret_key={}\nexness_account_id=a\n\
             exness_access_point=https://x\n",
                "a1".repeat(32)
            ))
            .is_some()
        );
        assert!(
            parse(
                "exness_api_key=k\nexness_secret_key=not-a-key\nexness_account_id=a\n\
             exness_access_point=https://x\n"
            )
            .is_none()
        );
    }

    #[test]
    fn the_signed_headers_describe_the_request_they_carry() {
        let config = parse(
            "exness_api_key=key123\n\
             exness_secret_key=000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f\n\
             exness_account_id=42\n\
             exness_access_point=https://api.example\n",
        )
        .expect("a complete file");
        let headers = config.headers("/v1/x?y=1", 1_700_000_000_000);
        let get = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_else(|| panic!("{name}"))
        };
        assert_eq!(get("EXN-API-KEY"), "key123");
        assert_eq!(get("EXN-TIMESTAMP"), "1700000000000");
        assert_eq!(get("EXN-SIGN-VERSION"), "1");
        assert_eq!(get("EXN-IDEMPOTENCY-KEY"), "");
        let data = URL_SAFE_NO_PAD.decode(get("EXN-DATA")).expect("base64url");
        let payload: serde_json::Value = serde_json::from_slice(&data).expect("json");
        assert_eq!(payload["path"], "/v1/x?y=1");
        assert_eq!(payload["method"], "GET");
        assert_eq!(payload["body_hash"], EMPTY_BODY_HASH);
        // The signature is 64 bytes and is not the payload it signs.
        assert_eq!(
            URL_SAFE_NO_PAD
                .decode(get("EXN-SIGN"))
                .expect("base64url")
                .len(),
            64
        );
    }

    #[test]
    fn a_candles_answer_is_read_back() {
        let candles = parse_candles(
            r#"{"candles":[
                {"time":"2026-12-21T10:00:00.000Z","open":1.06,"high":1.07,"low":1.05,"close":1.065,"volume":12.5},
                {"time":"2026-12-21T10:01:00.000Z","open":1.065,"high":1.066,"low":1.064,"close":1.0655}
            ]}"#,
        )
        .expect("candles");
        assert_eq!(candles.len(), 2);
        assert_eq!(candles[0].open, 1.06);
        assert_eq!(candles[0].close_time, candles[0].open_time + 59_999);
        assert_eq!(
            candles[1].volume, 0.0,
            "a missing volume reads as none traded"
        );
        assert!(parse_candles(r#"{"nope":[]}"#).is_err());
    }
}
