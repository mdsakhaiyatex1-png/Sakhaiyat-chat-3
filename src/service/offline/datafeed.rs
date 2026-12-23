//! Dukascopy's datafeed: the addresses its minute files are had from, the browser headers it
//! insists on, and the delta-encoded JSON they answer with, read back into candles.
//!
//! The datafeed serves one file per UTC day of minute candles. A completed day is at
//! `/candles/minute/{code}/BID/{year}/{month}/{day}`; the day still running is only ever had from
//! the active-bucket address `/candles/minute/{code}/BID?from={day start}`, which answers with
//! the whole day so far (a completed-bucket address for it answers 400). A day the market never
//! opened answers 200 with no candles; a date before the instrument listed answers 404.

use degenview_market::error::{ErrorKind, ProviderError};
use degenview_market::ports::http;
use degenview_market_core::calendar::civil_from_days;
use degenview_market_core::{DataSource, Kline};

/// The root of the data API dukascopy-node itself reads (its `data-api.ts`).
const ROOT: &str = "https://jetta.dukascopy.com/v1";

/// The chart the datafeed is the backend of: without these the host answers 429.
pub(super) fn headers() -> [(&'static str, &'static str); 3] {
    [
        ("Referer", "https://chart.dukascopy.com"),
        ("Origin", "https://chart.dukascopy.com"),
        (
            "User-Agent",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36",
        ),
    ]
}

/// Something that gets a URL's body: the shared transport in the running app, a table of replies
/// in a test.
pub(super) trait Fetch: Send + Sync {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<String, FeedError>;
}

/// Why a datafeed request got no file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum FeedError {
    /// The datafeed has no file at that address (before the instrument listed).
    Missing,
    /// The host answered with this status.
    Status(u16),
    /// No answer came.
    Network(String),
}

/// The running app's transport: the shared agent, the datafeed's headers, one retry.
pub(super) struct NetFetch;

impl Fetch for NetFetch {
    fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<String, FeedError> {
        crate::service::net::http::get_text(
            url,
            headers,
            crate::service::net::http::Retry::Transient,
        )
        .map_err(|error| match error {
            crate::service::net::http::Error::Status(404) => FeedError::Missing,
            crate::service::net::http::Error::Status(status) => FeedError::Status(status),
            crate::service::net::http::Error::BodyTooLarge(limit) => {
                FeedError::Network(format!("response exceeds {limit} bytes"))
            }
            crate::service::net::http::Error::Network(message) => FeedError::Network(message),
        })
    }
}

/// The datafeed's name for a market: `EURUSD` → `EUR-USD`, the code every address takes.
pub(super) fn code(id: &str) -> String {
    if id.len() == 6 && id.is_ascii() {
        format!("{}-{}", &id[..3], &id[3..])
    } else {
        id.to_owned()
    }
}

/// The address of `day_ms`'s minute file: the active bucket while the day is still running,
/// the completed one after it.
pub(super) fn day_url(id: &str, day_ms: i64, now_ms: i64) -> String {
    let days = day_ms.div_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let base = format!("{ROOT}/candles/minute/{}/BID", code(id));
    if now_ms >= day_ms && now_ms < day_ms + 86_400_000 {
        format!("{base}?from={day_ms}")
    } else {
        format!("{base}/{year}/{month}/{day}")
    }
}

/// What a day file holds, once read: the candles it names, oldest first. The body is the raw
/// answer, so an empty day is the datafeed's own `{...,"times":[]}` and a date before the
/// instrument listed is the marker [`EMPTY_DAY`] written in its place.
pub(super) fn decode_day(body: &str, day_ms: i64) -> Result<Vec<Kline>, ProviderError> {
    if body.trim() == EMPTY_DAY {
        return Ok(Vec::new());
    }
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|error| ProviderError::malformed(DataSource::Dukascopy, error))?;
    if let Some(status) = value.get("statusCode").and_then(serde_json::Value::as_u64) {
        return Err(ProviderError::http(
            DataSource::Dukascopy,
            http::Error::Status(status as u16),
        ));
    }
    // A day the market never opened answers with null prices and no rows.
    if value
        .get("times")
        .and_then(serde_json::Value::as_array)
        .is_none_or(Vec::is_empty)
    {
        return Ok(Vec::new());
    }
    let shift = number(&value, "shift")? as i64;
    if shift <= 0 {
        return Err(ProviderError::malformed(
            DataSource::Dukascopy,
            "invalid candle shift",
        ));
    }
    let multiplier = number(&value, "multiplier")?;
    let mut open = number(&value, "open")?;
    let mut high = number(&value, "high")?;
    let mut low = number(&value, "low")?;
    let mut close = number(&value, "close")?;
    let mut at = integer(&value, "timestamp")?;
    let times = numbers(&value, "times")?;
    let opens = numbers(&value, "opens")?;
    let highs = numbers(&value, "highs")?;
    let lows = numbers(&value, "lows")?;
    let closes = numbers(&value, "closes")?;
    let volumes = numbers(&value, "volumes")?;
    if times.len() != opens.len()
        || times.len() != highs.len()
        || times.len() != lows.len()
        || times.len() != closes.len()
        || times.len() != volumes.len()
    {
        return Err(ProviderError::malformed(
            DataSource::Dukascopy,
            "candle rows of different lengths",
        ));
    }
    let day_end = day_ms + 86_400_000;
    let mut candles = Vec::with_capacity(times.len());
    for index in 0..times.len() {
        // Each row is a step from the one before it: the first row is the candle the absolute
        // fields describe (its deltas are zero), and every price below is cumulative.
        at += times[index] as i64 * shift;
        open += opens[index] * multiplier;
        high += highs[index] * multiplier;
        low += lows[index] * multiplier;
        close += closes[index] * multiplier;
        if at < day_ms || at >= day_end {
            continue;
        }
        candles.push(Kline {
            open_time: at,
            close_time: at + shift - 1,
            open,
            high,
            low,
            close,
            volume: volumes[index],
        });
    }
    Ok(candles)
}

/// The marker written where the datafeed has no file at all, so a date before the instrument
/// listed is not asked for again this run.
pub(super) const EMPTY_DAY: &str = r#"{"empty":true}"#;

/// A refused file, as the kinds table reads it.
pub(super) fn provider_error(error: FeedError) -> ProviderError {
    if error == FeedError::Missing {
        return ProviderError::new(DataSource::Dukascopy, ErrorKind::NoData);
    }
    ProviderError::new(DataSource::Dukascopy, kind_of(error))
}

/// A failure the kinds table reads: a refusal the datafeed's own words name, or a transport
/// failure of the request.
pub(super) fn kind_of(error: FeedError) -> ErrorKind {
    match error {
        FeedError::Status(429) => ErrorKind::RateLimited,
        FeedError::Status(403) => ErrorKind::Blocked,
        FeedError::Status(status) => ErrorKind::Transport(http::Error::Status(status)),
        FeedError::Network(message) => ErrorKind::Transport(http::Error::Network(message)),
        // A missing file is answered as an empty day by the caller, never as an error.
        FeedError::Missing => ErrorKind::NoData,
    }
}

fn number(value: &serde_json::Value, key: &str) -> Result<f64, ProviderError> {
    value
        .get(key)
        .and_then(serde_json::Value::as_f64)
        .ok_or_else(|| {
            ProviderError::malformed(DataSource::Dukascopy, format!("expected a number {key}"))
        })
}

fn integer(value: &serde_json::Value, key: &str) -> Result<i64, ProviderError> {
    value
        .get(key)
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| {
            ProviderError::malformed(DataSource::Dukascopy, format!("expected an integer {key}"))
        })
}

fn numbers(value: &serde_json::Value, key: &str) -> Result<Vec<f64>, ProviderError> {
    let rows = value
        .get(key)
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            ProviderError::malformed(DataSource::Dukascopy, format!("expected a list {key}"))
        })?;
    rows.iter()
        .map(|row| {
            row.as_f64().ok_or_else(|| {
                ProviderError::malformed(
                    DataSource::Dukascopy,
                    format!("expected a number in {key}"),
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One absolute candle and three steps, as the datafeed writes them.
    const BODY: &str = r#"{
        "timestamp": 1749081600000, "multiplier": 1.0E-5,
        "open": 1.14209, "high": 1.14217, "low": 1.14192, "close": 1.14210,
        "shift": 60000,
        "times": [0, 1, 1, 2],
        "opens": [0, 1, -5, 3],
        "highs": [0, 0, 2, -1],
        "lows": [0, 1, -3, 0],
        "closes": [0, 3, -4, 2],
        "volumes": [12.5, 8.25, 9.0, 7.75]
    }"#;

    #[test]
    fn the_steps_of_a_day_are_read_back_as_candles_on_its_grid() {
        let day_ms = 1_749_081_600_000;
        let candles = decode_day(BODY, day_ms).expect("a day");
        assert_eq!(candles.len(), 4);
        assert_eq!(candles[0].open_time, day_ms);
        assert_eq!(candles[0].open, 1.14209);
        // The second candle steps one shift and one unit of price from the first.
        assert_eq!(candles[1].open_time, day_ms + 60_000);
        // The step is a f64 addition of the multiplier, and these are its exact results.
        assert_eq!(candles[1].open, 1.14209 + 1.0e-5);
        assert_eq!(candles[1].close, 1.14210 + 3.0e-5);
        assert_eq!(candles[1].close_time, day_ms + 120_000 - 1);
        // The fourth candle steps two shifts (a minute the market did not trade).
        assert_eq!(candles[3].open_time, day_ms + 4 * 60_000);
        assert_eq!(candles[3].volume, 7.75);
        assert!(
            candles
                .windows(2)
                .all(|pair| pair[0].open_time < pair[1].open_time)
        );
    }

    #[test]
    fn a_day_the_market_never_opened_holds_no_candles() {
        let body = r#"{"timestamp":1749254400000,"multiplier":1.0E-5,
            "open":null,"high":null,"low":null,"close":null,"shift":60000,
            "times":[],"opens":[],"highs":[],"lows":[],"closes":[],"volumes":[]}"#;
        assert_eq!(
            decode_day(body, 1_749_254_400_000).expect("empty"),
            Vec::new()
        );
        assert_eq!(decode_day(EMPTY_DAY, 0).expect("marker"), Vec::new());
    }

    #[test]
    fn an_answer_of_the_hosts_own_saying_is_a_kind() {
        let body = r#"{"data":null,"error":"From time is too late","statusCode":400}"#;
        let error = decode_day(body, 0).expect_err("an error answer");
        assert_eq!(error.kind, ErrorKind::Transport(http::Error::Status(400)));
        assert!(decode_day("not json", 0).is_err());
    }

    #[test]
    fn a_market_is_named_the_way_the_datafeed_names_it() {
        assert_eq!(code("EURUSD"), "EUR-USD");
        assert_eq!(code("XAUUSD"), "XAU-USD");
        assert_eq!(code("USDJPY"), "USD-JPY");
    }

    #[test]
    fn the_day_still_running_is_asked_for_at_its_active_address() {
        let day_ms = 1_749_081_600_000; // 2025-06-05
        let inside = day_ms + 3 * 3_600_000;
        assert_eq!(
            day_url("EURUSD", day_ms, inside),
            format!("{ROOT}/candles/minute/EUR-USD/BID?from={day_ms}")
        );
        // After the day has passed (and before it began) the completed address stands.
        assert_eq!(
            day_url("EURUSD", day_ms, day_ms + 86_400_000),
            format!("{ROOT}/candles/minute/EUR-USD/BID/2025/6/5")
        );
        assert_eq!(
            day_url("EURUSD", day_ms, day_ms - 1),
            format!("{ROOT}/candles/minute/EUR-USD/BID/2025/6/5")
        );
    }
}
