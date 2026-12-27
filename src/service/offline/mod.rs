//! Offline-first market data: a year of minute candles kept on this computer, filled from
//! Dukascopy's datafeed, and — when live is on and the `api` file is there — corrected at the
//! newest end by Exness.
//!
//! The order a candle comes through is the store first (what is already here answers
//! immediately, and with live off it is all that answers), then the datafeed's day files for
//! anything the store is missing, then the Exness tail over the last couple of hours. The day
//! files are minute files; every other timeframe the chart asks for is folded out of them by
//! the venue itself, so one store serves them all. Nothing older than [`HISTORY_DAYS`] is
//! kept or looked for.
//!
//! The live switch is read from a file beside the store, so a run that starts with the app
//! closed comes back the way it was left.

mod datafeed;
mod download;
mod exness;
mod store;

#[cfg(test)]
mod tests;

use degenview_market::dukascopy::{HISTORY_DAYS, Instrument, instrument_of};
use degenview_market::error::ProviderError;
use degenview_market::ports::history::History;
use degenview_market::ports::http;
use degenview_market_core::Kline;
use degenview_market_core::market::quote::SourceQuote;
use std::collections::BTreeMap;
#[cfg(not(test))]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use datafeed::{FeedError, Fetch};
use store::Store;

pub use download::{Progress, Report};
pub use exness::{FileStatus, create_file, file_status};

/// This build's `api` file, written on first run where the phone cannot write one by hand.
#[cfg(target_os = "android")]
pub fn seed_api_file() {
    exness::seed_baked_file();
}

/// What the download job is doing right now, as the page reads it: no file, no queue, just the
/// job's own answer while it runs and its report when it ends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DownloadProgress {
    pub running: bool,
    pub symbol: String,
    pub done: usize,
    pub total: usize,
    pub report: Option<Report>,
}

static PROGRESS: Mutex<Option<DownloadProgress>> = Mutex::new(None);
static CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// The job's progress, `None` before the first download of this run.
/// The markets the Download page offers, as the datafeed lists them: the view asks here rather
/// than naming the datafeed's own list.
pub fn downloadable_markets() -> &'static [Instrument] {
    &degenview_market::dukascopy::INSTRUMENTS
}

pub fn download_progress() -> Option<DownloadProgress> {
    PROGRESS.lock().expect("a lock").clone()
}

/// Marks a download as started, before the worker picks it up, so the page never offers a
/// second start in the gap.
pub fn begin_download() {
    *PROGRESS.lock().expect("a lock") = Some(DownloadProgress {
        running: true,
        ..DownloadProgress::default()
    });
}

/// Stops the job between days; the days already written stay.
pub fn cancel_download() {
    if let Some(cancel) = CANCEL.lock().expect("a lock").as_ref() {
        cancel.store(true, Ordering::Relaxed);
    }
}

/// One day, in the milliseconds every timestamp here is counted in.
const DAY_MS: i64 = 86_400_000;

/// One minute, the store's own candle length.
const MINUTE_MS: i64 = 60_000;

/// How often the day still running may be refetched, and the Exness tail with it.
const TAIL_AFTER_MS: i64 = 15_000;

/// How long a failed network attempt keeps the next one waiting: an unreachable network costs
/// one attempt per window instead of one per frame, so the store's days keep answering.
const NETWORK_PAUSE_MS: i64 = 60_000;

/// How far back the Exness overlay reaches: the store's minutes stand below it.
const TAIL_OVERLAY_MS: i64 = 2 * 3_600_000;

/// The pace of the fill and the download job: the datafeed asks for about one request per
/// hundred milliseconds, no matter how many days a window is short.
const PACE: Duration = Duration::from_millis(100);

/// Whether the app runs live: the datafeed is filled as things come, Exness corrects the tail,
/// the day running is refreshed. With it off the store alone answers — no request leaves the
/// computer, whatever the network is doing.
static LIVE: AtomicBool = AtomicBool::new(true);
static LIVE_STARTED: Once = Once::new();

/// Whether a download waits for WiFi — the Offline page's switch, on by default, so a year
/// of minutes never rides a phone's mobile data by accident.
static WIFI_ONLY: AtomicBool = AtomicBool::new(true);

/// Whether live is on.
pub fn live() -> bool {
    LIVE_STARTED.call_once(|| {
        #[cfg(not(test))]
        if let Some(remembered) = read_live_file() {
            LIVE.store(remembered, Ordering::Relaxed);
        }
    });
    LIVE.load(Ordering::Relaxed)
}

/// Turns live on or off, remembered for the runs to come.
pub fn set_live(on: bool) {
    LIVE_STARTED.call_once(|| {});
    LIVE.store(on, Ordering::Relaxed);
    #[cfg(not(test))]
    write_live_file(on);
}

/// Whether a download waits for WiFi (the Offline page's switch, on by default).
pub fn wifi_only() -> bool {
    WIFI_ONLY.load(Ordering::Relaxed)
}

/// Remembers the Offline page's WiFi-only switch.
pub fn set_wifi_only(on: bool) {
    WIFI_ONLY.store(on, Ordering::Relaxed);
}

/// Whether a download may go out on the network right now: anything goes when the switch is
/// off; with it on, only WiFi. The phone answers for its active network; elsewhere there is
/// no metered link to spare.
pub fn download_network_ok() -> bool {
    if !wifi_only() {
        return true;
    }
    #[cfg(target_os = "android")]
    {
        crate::service::system::android::wifi_connected()
    }
    #[cfg(not(target_os = "android"))]
    {
        true
    }
}

#[cfg(not(test))]
fn live_file() -> Option<PathBuf> {
    Some(crate::paths::data_dir()?.join("offline").join("live"))
}

#[cfg(not(test))]
fn read_live_file() -> Option<bool> {
    let text = std::fs::read_to_string(live_file()?).ok()?;
    match text.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

#[cfg(not(test))]
fn write_live_file(on: bool) {
    if let Some(path) = live_file()
        && let Some(parent) = path.parent()
    {
        let _ = std::fs::create_dir_all(parent);
        let _ = std::fs::write(path, if on { "1" } else { "0" });
    }
}

/// The one history service: the store under the data folder, the datafeed's transport, the
/// Exness keys if the `api` file has them.
pub fn history() -> Arc<HistoryService> {
    static HISTORY: OnceLock<Arc<HistoryService>> = OnceLock::new();
    HISTORY
        .get_or_init(|| Arc::new(HistoryService::production()))
        .clone()
}

pub struct HistoryService {
    store: Store,
    fetch: Arc<dyn Fetch>,
    exness: exness::Client,
    /// Per market: when the day running was last refetched, and the Exness candles had then.
    tails: Mutex<std::collections::HashMap<String, Tail>>,
    /// The pause between datafeed requests; zero in a test.
    pause_ms: u64,
    /// When the last network failure said to try again; zero means the network is clear.
    net_retry_at: AtomicI64,
}

#[derive(Clone, Default)]
struct Tail {
    at: i64,
    exness: Vec<Kline>,
}

impl HistoryService {
    fn production() -> Self {
        let fetch: Arc<dyn Fetch> = Arc::new(datafeed::NetFetch);
        Self {
            store: Store::new(),
            exness: exness::Client::new(fetch.clone()),
            fetch,
            tails: Mutex::new(std::collections::HashMap::new()),
            pause_ms: PACE.as_millis() as u64,
            net_retry_at: AtomicI64::new(0),
        }
    }

    /// The network failed this recently, so nothing asks it again until the pause is over.
    fn network_paused(&self, now_ms: i64) -> bool {
        now_ms < self.net_retry_at.load(Ordering::Relaxed)
    }

    /// The network did not answer: hold the next attempt for [`NETWORK_PAUSE_MS`].
    fn network_failed(&self, now_ms: i64) {
        self.net_retry_at
            .store(now_ms + NETWORK_PAUSE_MS, Ordering::Relaxed);
    }

    /// The network answered: attempts may go at once again.
    fn network_ok(&self) {
        self.net_retry_at.store(0, Ordering::Relaxed);
    }

    /// The oldest timestamp the app will answer from: the year it keeps.
    fn cap_start(&self, now_ms: i64) -> i64 {
        now_ms - HISTORY_DAYS * DAY_MS
    }

    /// Fills the days of `[start_ms, end_ms)` the store does not hold from the datafeed,
    /// appending their candles to `rows`. One failed attempt per pause window: every frame
    /// asks for a page, and an unreachable network must cost one stall, not one per frame —
    /// the store's days answer regardless.
    fn fill_missing_days(
        &self,
        instrument: &Instrument,
        start_ms: i64,
        end_ms: i64,
        now_ms: i64,
        rows: &mut Vec<Kline>,
    ) -> Result<(), ProviderError> {
        if !live() {
            return Ok(());
        }
        for day in self.store.missing_days(instrument.id, start_ms, end_ms) {
            if self.network_paused(now_ms) {
                break;
            }
            match self.fetch_day(instrument, day, now_ms) {
                Ok(body) => {
                    self.network_ok();
                    rows.extend(datafeed::decode_day(&body, day)?);
                }
                // A date before the instrument listed: the marker is written, no candles.
                Err(FeedError::Missing) => {}
                // The network will not answer: the store's days are the answer today.
                Err(FeedError::Network(_)) => {
                    self.network_failed(now_ms);
                    break;
                }
                Err(_) => break,
            }
            self.pace();
        }
        Ok(())
    }

    /// The newest `limit` candles of `symbol` opening before `before`, oldest first, none
    /// older than a year.
    ///
    /// What is in the store is answered at once. With live on, days the store is missing are
    /// filled from the datafeed (paced, and not at all while the network is unreachable — the
    /// store's days answer regardless), the day running is refreshed from its active address,
    /// and the Exness tail corrects the newest minutes when the `api` file is there.
    pub fn page(
        &self,
        symbol: &str,
        limit: usize,
        now_ms: i64,
        before: Option<i64>,
    ) -> Result<Vec<Kline>, ProviderError> {
        let instrument = instrument_of(symbol)?;
        if limit == 0 {
            return Ok(Vec::new());
        }
        let end = before.unwrap_or(now_ms + 1);
        let cap = self.cap_start(now_ms);
        let window_start = (end - limit as i64 * MINUTE_MS).max(cap);
        let today = now_ms.div_euclid(DAY_MS) * DAY_MS;
        if live() && end > today {
            self.refresh(instrument, now_ms);
        }
        let mut rows = self.store.read_window(instrument.id, window_start, end)?;
        self.fill_missing_days(instrument, window_start, end, now_ms, &mut rows)?;
        // The window is counted in wall-clock minutes, but a closed market holds no trades
        // in it: the newest `limit` minutes of a weekend (or a holiday, or the hours before
        // a low timeframe's reach opens) are empty, and a one-minute chart would draw
        // nothing though the store holds the last trading day just behind the gap. Widen
        // the window backwards, a chunk at a time, until it holds `limit` trading candles
        // or the year the app keeps runs out — with live off the store's own days are all
        // it reaches back through, so an offline chart finds its last trading day too.
        rows.retain(|row| row.open_time >= cap && row.open_time < end);
        let step = (end - window_start).max(DAY_MS);
        let mut chunk_end = window_start.div_euclid(DAY_MS) * DAY_MS;
        while rows.len() < limit && chunk_end > cap {
            let chunk_start = (chunk_end - step).max(cap);
            let mut chunk = self
                .store
                .read_window(instrument.id, chunk_start, chunk_end)?;
            self.fill_missing_days(instrument, chunk_start, chunk_end, now_ms, &mut chunk)?;
            rows.splice(0..0, chunk);
            chunk_end = chunk_start.div_euclid(DAY_MS) * DAY_MS;
        }
        // The year the app keeps: older candles are pruned as new days arrive, and never
        // looked for here either.
        rows.retain(|row| row.open_time >= cap && row.open_time < end);
        // The Exness tail, over the store's own newest minutes — the seam the live overlay
        // is there to close.
        if live()
            && let Some(tail) = self
                .tails
                .lock()
                .expect("a lock")
                .get(instrument.id)
                .cloned()
        {
            let mut newest = BTreeMap::new();
            for candle in tail.exness {
                if candle.open_time >= window_start && candle.open_time < end {
                    newest.insert(candle.open_time, candle);
                }
            }
            let mut merged: BTreeMap<i64, Kline> =
                rows.into_iter().map(|row| (row.open_time, row)).collect();
            merged.extend(newest);
            rows = merged.into_values().collect();
        } else {
            rows.sort_by_key(|row| row.open_time);
        }
        // A page is answered newest-first: with more candles than fit, the oldest go.
        if rows.len() > limit {
            rows.drain(..rows.len() - limit);
        }
        Ok(rows)
    }

    /// The quote of `symbol`: the newest close the store holds (today's, refreshed when live
    /// is on), the close of the trading day before it, and when that close was made.
    pub fn quote(&self, symbol: &str, now_ms: i64) -> Option<SourceQuote> {
        let instrument = instrument_of(symbol).ok()?;
        if live() {
            self.refresh(instrument, now_ms);
        }
        let today = now_ms.div_euclid(DAY_MS) * DAY_MS;
        let mut newest: Option<Kline> = None;
        let mut previous: Option<Kline> = None;
        let mut day = today;
        // A week back is enough: the weekend sits between two trading days, and a holiday
        // between two more, but a whole week without a trade means there is no quote.
        for _ in 0..8 {
            if let Some(body) = self.store.read_day(instrument.id, day)
                && let Ok(candles) = datafeed::decode_day(&body, day)
                && let Some(last) = candles.last()
            {
                if newest.is_none() {
                    newest = Some(last.clone());
                } else {
                    previous = Some(last.clone());
                    break;
                }
            }
            day -= DAY_MS;
        }
        let price = newest?;
        Some(SourceQuote {
            price: price.close,
            previous_day_price: previous.map(|row| row.close),
            volume_24h: None,
            volume_kind: None,
            timestamp_ms: Some(price.close_time),
        })
    }

    /// Refetches the day still running (and the Exness tail with it), at most once every
    /// [`TAIL_AFTER_MS`] per market. Failures are remembered as attempts, so an unreachable
    /// network is not hammered by every chart refresh.
    fn refresh(&self, instrument: &Instrument, now_ms: i64) {
        let due = self
            .tails
            .lock()
            .expect("a lock")
            .get(instrument.id)
            .is_none_or(|tail| now_ms - tail.at >= TAIL_AFTER_MS);
        if !due {
            return;
        }
        // An unreachable network is not asked again until the pause is over: the refresh runs
        // on the frame that draws the chart, and a dead network must not stall it.
        if self.network_paused(now_ms) {
            return;
        }
        let mut tail = Tail {
            at: now_ms,
            exness: Vec::new(),
        };
        let today = now_ms.div_euclid(DAY_MS) * DAY_MS;
        match self.fetch_day(instrument, today, now_ms) {
            Ok(_) => self.network_ok(),
            Err(FeedError::Network(_)) => self.network_failed(now_ms),
            // An answer the host gave (or a day it does not have) is not an unreachable network.
            Err(_) => {}
        }
        if self.exness.config().is_some()
            && let Ok(candles) =
                self.exness
                    .candles(instrument.id, now_ms - TAIL_OVERLAY_MS, now_ms + 1)
        {
            tail.exness = candles;
        }
        self.tails
            .lock()
            .expect("a lock")
            .insert(instrument.id.to_owned(), tail);
    }

    /// One day's file into the store: the answer as it stands, or the empty marker where the
    /// datafeed has no file at all.
    fn fetch_day(
        &self,
        instrument: &Instrument,
        day_ms: i64,
        now_ms: i64,
    ) -> Result<String, FeedError> {
        let url = datafeed::day_url(instrument.id, day_ms, now_ms);
        let body = match self.fetch.get(&url, &datafeed::headers()) {
            Ok(body) => body,
            Err(FeedError::Missing) => {
                let _ = self
                    .store
                    .write_day(instrument.id, day_ms, datafeed::EMPTY_DAY);
                return Err(FeedError::Missing);
            }
            Err(error) => return Err(error),
        };
        // The disk refusing the write must not stop the candles this answer carries: the page
        // uses them now, and the next refresh writes the day again — a full disk pauses no
        // live flow on the strength of a save that failed.
        let _ = self.store.write_day(instrument.id, day_ms, &body);
        Ok(body)
    }

    fn pace(&self) {
        if self.pause_ms > 0 {
            std::thread::sleep(Duration::from_millis(self.pause_ms));
        }
    }

    /// The markets with days and bytes stored, as the page shows them.
    pub fn stored(&self) -> Vec<(String, usize, u64)> {
        self.store.all_stats()
    }

    /// Reads the `api` file again at the next look — after the page writes it.
    pub fn reload_api(&self) {
        self.exness.reload();
    }

    /// Downloads the year for `symbols`, one day at a time, `progress` called as it goes and
    /// `cancel` stopping it between days. The work itself runs on the caller's thread — the
    /// page runs it on the work queue.
    pub fn download(
        &self,
        symbols: &[String],
        progress: impl Fn(Progress),
        cancel: Arc<AtomicBool>,
    ) -> Report {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as i64);
        let fetch = self.fetch.clone();
        download::run(
            symbols,
            &self.store,
            &fetch,
            &cancel,
            &progress,
            now_ms,
            if self.pause_ms == 0 {
                Duration::ZERO
            } else {
                PACE
            },
        )
    }

    /// Runs the download on the caller's thread with its progress published for the page: a
    /// stop between days, the report when it ends.
    pub fn start_download(&self, symbols: &[String]) -> Report {
        let cancel = Arc::new(AtomicBool::new(false));
        *CANCEL.lock().expect("a lock") = Some(cancel.clone());
        *PROGRESS.lock().expect("a lock") = Some(DownloadProgress {
            running: true,
            ..DownloadProgress::default()
        });
        let report = self.download(
            symbols,
            |progress| {
                *PROGRESS.lock().expect("a lock") = Some(DownloadProgress {
                    running: true,
                    symbol: progress.symbol,
                    done: progress.days_done,
                    total: progress.days_total,
                    report: None,
                });
            },
            cancel,
        );
        *CANCEL.lock().expect("a lock") = None;
        *PROGRESS.lock().expect("a lock") = Some(DownloadProgress {
            running: false,
            report: Some(report.clone()),
            ..DownloadProgress::default()
        });
        report
    }
}

impl History for HistoryService {
    fn page(
        &self,
        symbol: &str,
        base: degenview_market_core::Timeframe,
        limit: usize,
        before: Option<i64>,
        now_ms: i64,
    ) -> Result<Vec<Kline>, ProviderError> {
        // The store keeps minutes and the venue folds every other length out of them, so the
        // one base it answers in is the one it is asked for.
        if base != degenview_market_core::Timeframe::MINUTE_1 {
            return Err(ProviderError::malformed(
                degenview_market_core::DataSource::Dukascopy,
                "the offline store keeps minute candles",
            ));
        }
        HistoryService::page(self, symbol, limit, now_ms, before)
    }

    fn quote(&self, symbol: &str, now_ms: i64) -> Option<SourceQuote> {
        HistoryService::quote(self, symbol, now_ms)
    }
}

/// The transport errors the fill and the job speak of, once mapped the way the kinds table
/// reads them. (Kept beside the service so the mapping lives with its callers.)
#[allow(dead_code)]
fn transport_note(error: &FeedError) -> http::Error {
    match error {
        FeedError::Status(status) => http::Error::Status(*status),
        FeedError::Network(message) => http::Error::Network(message.clone()),
        FeedError::Missing => http::Error::Status(404),
    }
}
