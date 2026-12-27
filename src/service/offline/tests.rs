//! The offline service's own tests: a store that answers, a datafeed that is asked the right
//! addresses, live off meaning nothing leaves the computer, and the Exness tail closing the
//! seam at the newest minutes.

use super::*;
use datafeed::{FeedError, Fetch};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::MutexGuard;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

/// A transport whose answers are a table of URLs: everything else is a day's file, built from
/// the day the URL names.
pub(crate) struct FakeFeed {
    pub replies: Mutex<HashMap<String, Result<String, FeedError>>>,
    pub asked: Mutex<Vec<String>>,
}

impl Default for FakeFeed {
    fn default() -> Self {
        Self {
            replies: Mutex::new(HashMap::new()),
            asked: Mutex::new(Vec::new()),
        }
    }
}

impl FakeFeed {
    pub fn with_reply(&self, url: &str, reply: Result<String, FeedError>) {
        self.replies
            .lock()
            .expect("a lock")
            .insert(url.to_owned(), reply);
    }

    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().expect("a lock").clone()
    }
}

impl Fetch for FakeFeed {
    fn get(&self, url: &str, _headers: &[(&str, &str)]) -> Result<String, FeedError> {
        self.asked.lock().expect("a lock").push(url.to_owned());
        if let Some(reply) = self.replies.lock().expect("a lock").get(url) {
            return reply.clone();
        }
        Ok(day_body(day_of(url).unwrap_or(0)))
    }
}

/// One minute's candle at the start of `day_ms`, as the datafeed's answer reads once decoded.
pub(crate) fn day_body(day_ms: i64) -> String {
    format!(
        r#"{{"timestamp":{day_ms},"multiplier":1.0,"open":1.1,"high":1.2,"low":1.0,
            "close":1.15,"shift":60000,"times":[0],"opens":[0],"highs":[0],"lows":[0],
            "closes":[0],"volumes":[10]}}"#
    )
}

/// The day an address names: `?from=` for the active bucket, the path's own date after it.
fn day_of(url: &str) -> Option<i64> {
    if let Some(from) = url.split("from=").nth(1) {
        return from.parse().ok();
    }
    let mut parts = url.split('/').rev();
    let day: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let year: i64 = parts.next()?.parse().ok()?;
    Some(degenview_market_core::calendar::days_from_civil(year, month, day) * DAY_MS)
}

const DAY: i64 = 1_749_081_600_000; // 2025-06-05, a Thursday

/// The tests share one live switch: they set it directly (never through the file the running
/// app remembers it by) and put it back afterwards.
/// The lock every test that touches live takes, with live **off** for as long as it is held:
/// `live` defaults to on, so a test that does not say otherwise would race the ones that read the
/// store alone. The value the app had goes back when the guard drops.
fn live_guard() -> LiveOff {
    static GUARD: Mutex<()> = Mutex::new(());
    let guard = GUARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    LIVE_STARTED.call_once(|| {});
    let previous = LIVE.load(Ordering::Relaxed);
    LIVE.store(false, Ordering::Relaxed);
    LiveOff(guard, previous)
}

struct LiveOff(#[allow(dead_code)] MutexGuard<'static, ()>, bool);

impl Drop for LiveOff {
    fn drop(&mut self) {
        LIVE.store(self.1, Ordering::Relaxed);
    }
}

fn service(feed: &Arc<FakeFeed>, root: PathBuf) -> HistoryService {
    HistoryService {
        store: Store::at(root),
        fetch: feed.clone(),
        exness: exness::Client::new(feed.clone()),
        tails: Mutex::new(HashMap::new()),
        pause_ms: 0,
        net_retry_at: AtomicI64::new(0),
    }
}

fn temp_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("offline-svc-{name}-{nanos}"));
    let _ = std::fs::remove_dir_all(&root);
    root
}

#[test]
fn with_live_off_the_store_answers_and_nothing_is_asked_for() {
    let _guard = live_guard();
    let root = temp_root("offline");
    let feed = Arc::new(FakeFeed::default());
    let service = service(&feed, root.clone());
    service
        .store
        .write_day("EURUSD", DAY, &day_body(DAY))
        .expect("written");
    LIVE.store(false, Ordering::Relaxed);
    let answer = service.page("EURUSD", 60, DAY + 3 * 3_600_000, None);
    LIVE.store(true, Ordering::Relaxed);
    let rows = answer.expect("the store's day");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].open_time, DAY);
    assert!(
        feed.asked().is_empty(),
        "a run with live off must not send a single request: {:?}",
        feed.asked()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_day_the_store_is_missing_is_filled_from_the_datafeed() {
    let _guard = live_guard();
    LIVE.store(true, Ordering::Relaxed);
    let root = temp_root("fill");
    let feed = Arc::new(FakeFeed::default());
    let service = service(&feed, root.clone());
    // Ten hours back from mid-afternoon: yesterday and today are both in the window.
    let now_ms = DAY + 15 * 3_600_000;
    let rows = service.page("EURUSD", 1_440, now_ms, None).expect("filled");
    let asked = feed.asked();
    assert!(
        asked
            .iter()
            .any(|url| url.contains("/EUR-USD/BID/2025/6/4")),
        "the completed day behind: {asked:?}"
    );
    assert!(
        asked.iter().any(|url| url.contains("/EUR-USD/BID?from=")),
        "the day running from its active address: {asked:?}"
    );
    assert!(rows.iter().any(|row| row.open_time == DAY - DAY_MS));
    assert!(rows.iter().any(|row| row.open_time == DAY));
    // What was fetched is in the store now: the next page need not ask again.
    let before = feed.asked().len();
    service
        .page("EURUSD", 1_440, now_ms, None)
        .expect("from the store");
    assert_eq!(
        feed.asked().len(),
        before,
        "the store's days are not refetched"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_date_before_the_instrument_listed_is_kept_as_an_empty_day() {
    let _guard = live_guard();
    LIVE.store(true, Ordering::Relaxed);
    let root = temp_root("listed");
    let feed = Arc::new(FakeFeed::default());
    // The datafeed answers 404 for a date before EURUSD listed (it listed far earlier, but
    // the address is the same).
    feed.with_reply(
        &datafeed::day_url("EURUSD", DAY - 40 * DAY_MS, DAY),
        Err(FeedError::Missing),
    );
    let service = service(&feed, root.clone());
    let now_ms = DAY - 39 * DAY_MS;
    service
        .page("EURUSD", 1_440, now_ms, None)
        .expect("an empty day is not an error");
    assert_eq!(
        service
            .store
            .read_day("EURUSD", DAY - 40 * DAY_MS)
            .expect("the marker"),
        datafeed::EMPTY_DAY
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn nothing_older_than_the_year_is_answered_or_asked_for() {
    let _guard = live_guard();
    let root = temp_root("cap");
    let feed = Arc::new(FakeFeed::default());
    let service = service(&feed, root.clone());
    let old = DAY - 400 * DAY_MS;
    service
        .store
        .write_day("EURUSD", old, &day_body(old))
        .expect("written");
    let rows = service
        .page("EURUSD", 2_000_000, DAY + 3 * 3_600_000, None)
        .expect("a year at most");
    assert!(rows.iter().all(|row| row.open_time >= DAY - 365 * DAY_MS));
    assert!(!feed.asked().iter().any(|url| url.contains("/2025/2/")) || rows.is_empty());
    // The old file itself is pruned by the job, not by reading; the cap is what pages keep.
    assert!(service.store.read_day("EURUSD", old).is_some());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_short_page_keeps_the_newest_candles_oldest_first() {
    let _guard = live_guard();
    let root = temp_root("tail");
    let feed = Arc::new(FakeFeed::default());
    let service = service(&feed, root.clone());
    for back in 0..3 {
        let day = DAY - back * DAY_MS;
        service
            .store
            .write_day("EURUSD", day, &day_body(day))
            .expect("written");
    }
    // A page holds the newest `limit` trading candles: counted in wall-clock minutes the
    // window reaches back a day and a bit, which holds two of the days' one candle each,
    // short of the limit — so it widens backwards and the third day answers too.
    let rows = service
        .page("EURUSD", 1_440, DAY + 3 * 3_600_000, None)
        .expect("three");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].open_time, DAY - 2 * DAY_MS);
    assert_eq!(rows[1].open_time, DAY - DAY_MS);
    assert_eq!(rows[2].open_time, DAY);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_window_over_a_closed_market_reaches_back_to_the_last_trading_day() {
    let _guard = live_guard();
    let root = temp_root("weekend");
    let feed = Arc::new(FakeFeed::default());
    let service = service(&feed, root.clone());
    // Thursday traded; Friday was a holiday the store holds as its empty marker. The page
    // is asked on Saturday, when the last sixty wall-clock minutes hold no trade at all:
    // a one-minute chart must still reach Thursday, offline, from the store alone.
    service
        .store
        .write_day("EURUSD", DAY, &day_body(DAY))
        .expect("written");
    service
        .store
        .write_day("EURUSD", DAY + DAY_MS, datafeed::EMPTY_DAY)
        .expect("written");
    let saturday = DAY + 2 * DAY_MS + 3 * 3_600_000;
    let rows = service
        .page("EURUSD", 60, saturday, None)
        .expect("thursday");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].open_time, DAY);
    assert!(
        feed.asked().is_empty(),
        "live off asks for nothing: {:?}",
        feed.asked()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_live_window_over_a_closed_market_fills_back_to_the_last_trading_day() {
    let _guard = live_guard();
    LIVE.store(true, Ordering::Relaxed);
    let root = temp_root("weekend-live");
    let feed = Arc::new(FakeFeed::default());
    let service = service(&feed, root.clone());
    // Only Thursday is stored. Friday (a holiday) and the running Saturday answer the
    // datafeed's missing file, so the widened window is filled day by day until Thursday
    // is the newest trading day there is.
    service
        .store
        .write_day("EURUSD", DAY, &day_body(DAY))
        .expect("written");
    let saturday = DAY + 2 * DAY_MS;
    feed.with_reply(
        &datafeed::day_url("EURUSD", saturday, saturday + 3 * 3_600_000),
        Err(FeedError::Missing),
    );
    feed.with_reply(
        &datafeed::day_url("EURUSD", DAY + DAY_MS, saturday + 3 * 3_600_000),
        Err(FeedError::Missing),
    );
    // One candle asked for: the widened window stops as soon as Thursday's file gives it,
    // rather than fetching the year behind it.
    let rows = service
        .page("EURUSD", 1, saturday + 3 * 3_600_000, None)
        .expect("thursday");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].open_time, DAY);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_refresh_failure_leaves_the_store_answering() {
    let _guard = live_guard();
    let root = temp_root("grace");
    let feed = Arc::new(FakeFeed::default());
    *feed.replies.lock().expect("a lock") = HashMap::from([(
        datafeed::day_url("EURUSD", DAY, DAY),
        Err(FeedError::Status(500)),
    )]);
    let service = service(&feed, root.clone());
    service
        .store
        .write_day("EURUSD", DAY - DAY_MS, &day_body(DAY - DAY_MS))
        .expect("written");
    // The window reaches into today, which cannot be fetched: yesterday's file is the answer,
    // and the failure is not an error the caller has to handle.
    let rows = service
        .page("EURUSD", 1_440, DAY + 3 * 3_600_000, None)
        .expect("the store answers");
    assert!(rows.iter().any(|row| row.open_time == DAY - DAY_MS));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_day_running_is_refreshed_once_per_window_of_time() {
    let _guard = live_guard();
    LIVE.store(true, Ordering::Relaxed);
    let root = temp_root("throttle");
    let feed = Arc::new(FakeFeed::default());
    let service = service(&feed, root.clone());
    let now_ms = DAY + 3 * 3_600_000;
    service.page("EURUSD", 60, now_ms, None).expect("first");
    service.page("EURUSD", 60, now_ms, None).expect("second");
    let active = feed
        .asked()
        .iter()
        .filter(|url| url.contains(&format!("?from={DAY}")))
        .count();
    assert_eq!(active, 1, "the running day is not refetched on every read");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_exness_tail_corrects_the_newest_minutes_of_the_store() {
    let _guard = live_guard();
    // The tail is a live overlay: this test is the one that wants live on under the guard.
    LIVE.store(true, Ordering::Relaxed);
    let root = temp_root("exness");
    let feed = Arc::new(FakeFeed::default());
    let service = HistoryService {
        store: Store::at(root.clone()),
        fetch: feed.clone(),
        exness: exness::Client::seeded(feed.clone(), exness::test_config()),
        tails: Mutex::new(HashMap::new()),
        pause_ms: 0,
        net_retry_at: AtomicI64::new(0),
    };
    service
        .store
        .write_day("EURUSD", DAY, &day_body(DAY))
        .expect("written");
    // A minute the store holds, answered with a different close by Exness, and one the store
    // does not hold at all.
    let corrected = DAY + 3 * 3_600_000;
    let fresh = corrected + 60_000;
    // The page is read two minutes after the correction — past the minute only Exness has
    // — so the overlay asks from two hours back to just past it, the window refresh()
    // builds.
    let now = corrected + 120_000;
    let iso = degenview_market_core::calendar::iso8601;
    let url = format!(
        "https://api.example/v1/market-data/accounts/42/candles?instrument=EURUSD\
         &price_type=bid&timeframe=M1&from={}&to={}",
        iso(now - TAIL_OVERLAY_MS),
        iso(now + 1)
    );
    feed.with_reply(
        &url,
        Ok(format!(
            r#"{{"candles":[
                {{"time":"{}","open":1.1,"high":1.3,"low":1.0,"close":1.25,"volume":5}},
                {{"time":"{}","open":1.25,"high":1.26,"low":1.24,"close":1.26}}
            ]}}"#,
            iso(corrected),
            iso(fresh)
        )),
    );
    let rows = service.page("EURUSD", 1_440, now, None).expect("overlay");
    let corrected_row = rows
        .iter()
        .find(|row| row.open_time == corrected)
        .expect("the corrected minute");
    assert_eq!(
        corrected_row.close, 1.25,
        "Exness's close wins over the store's"
    );
    assert!(
        rows.iter().any(|row| row.open_time == fresh),
        "the minute only Exness had is in the answer"
    );
    // The store's own file is untouched: the overlay is at read time.
    let stored = service.store.read_day("EURUSD", DAY).expect("the day");
    assert!(stored.contains("1.15"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_quote_carries_the_close_of_the_day_before() {
    let _guard = live_guard();
    let root = temp_root("quote");
    let feed = Arc::new(FakeFeed::default());
    let service = service(&feed, root.clone());
    let yesterday = DAY - DAY_MS;
    service
        .store
        .write_day(
            "EURUSD",
            yesterday,
            &day_body(yesterday).replace(r#""close":1.15"#, r#""close":1.09"#),
        )
        .expect("written");
    service
        .store
        .write_day(
            "EURUSD",
            DAY,
            &day_body(DAY).replace(r#""close":1.15"#, r#""close":1.12"#),
        )
        .expect("written");
    let quote = service
        .quote("EURUSD", DAY + 3 * 3_600_000)
        .expect("a quote");
    assert_eq!(quote.price, 1.12);
    assert_eq!(quote.previous_day_price, Some(1.09));
    assert_eq!(quote.timestamp_ms, Some(DAY + 60_000 - 1));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_unknown_market_is_refused_rather_than_guessed() {
    let _guard = live_guard();
    let root = temp_root("unknown");
    let feed = Arc::new(FakeFeed::default());
    let service = service(&feed, root.clone());
    let error = service
        .page("DOGEUSD", 60, DAY, None)
        .expect_err("not listed");
    assert_eq!(
        error.kind,
        degenview_market::error::ErrorKind::UnknownSymbol
    );
    assert!(service.quote("DOGEUSD", DAY).is_none());
    let _ = std::fs::remove_dir_all(&root);
}
