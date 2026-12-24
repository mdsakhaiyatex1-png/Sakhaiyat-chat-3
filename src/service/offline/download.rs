//! The download job behind the Offline page: a year of minute files for the markets chosen,
//! written into the store one day at a time, the oldest of it pruned as new days arrive.

use super::datafeed::{self, Fetch};
use super::store::Store;
use degenview_market::error::ProviderError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How far back the job goes: the year the app keeps.
fn history_days() -> i64 {
    degenview_market::dukascopy::HISTORY_DAYS
}

/// One symbol's share of the job, as the page shows it while the job runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub symbol: String,
    pub days_done: usize,
    pub days_total: usize,
    /// The bytes written for this symbol so far.
    pub bytes: u64,
}

/// What one market ended up with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SymbolReport {
    pub symbol: String,
    /// Days fetched and written.
    pub days_written: usize,
    /// Days the store already held (the job resumes where it stopped).
    pub days_skipped: usize,
    /// Days that failed; a failure is kept so the page can say so.
    pub days_failed: usize,
    pub bytes: u64,
    /// A short word about the first failure, for the notice.
    pub first_error: Option<String>,
}

/// What the whole job ended up with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub symbols: Vec<SymbolReport>,
    /// The job was stopped before its last day.
    pub cancelled: bool,
}

impl Report {
    pub fn days_written(&self) -> usize {
        self.symbols.iter().map(|report| report.days_written).sum()
    }

    pub fn days_failed(&self) -> usize {
        self.symbols.iter().map(|report| report.days_failed).sum()
    }
}

/// Runs the job for `symbols`, newest day first for each, resuming days the store already
/// holds. `progress` is called after every day; `cancel` stops the job between days. The day
/// still running is always fetched again — it is the one that grows.
pub fn run(
    symbols: &[String],
    store: &Store,
    fetch: &Arc<dyn Fetch>,
    cancel: &Arc<AtomicBool>,
    progress: &dyn Fn(Progress),
    now_ms: i64,
    pause: Duration,
) -> Report {
    let today = now_ms.div_euclid(86_400_000) * 86_400_000;
    let mut report = Report::default();
    'symbols: for symbol in symbols {
        let mut symbol_report = SymbolReport {
            symbol: symbol.clone(),
            ..SymbolReport::default()
        };
        let total = history_days() as usize;
        let mut day = today;
        for _ in 0..history_days() {
            if cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                report.symbols.push(symbol_report);
                break 'symbols;
            }
            // The WiFi-only switch leaves nothing to do on a metered link: the job stops
            // between days, and the next start on WiFi resumes where it stopped.
            if !super::download_network_ok() {
                report.cancelled = true;
                report.symbols.push(symbol_report);
                break 'symbols;
            }
            let is_today = day == today;
            let held = store.read_day(symbol, day).is_some();
            if held && !is_today {
                symbol_report.days_skipped += 1;
            } else {
                match fetch_day(fetch, store, symbol, day, now_ms) {
                    Ok(bytes) => {
                        symbol_report.days_written += 1;
                        symbol_report.bytes += bytes;
                        if pause > Duration::ZERO {
                            std::thread::sleep(pause);
                        }
                    }
                    Err(error) => {
                        symbol_report.days_failed += 1;
                        if symbol_report.first_error.is_none() {
                            symbol_report.first_error = Some(format!("{error:?}"));
                        }
                    }
                }
            }
            progress(Progress {
                symbol: symbol.clone(),
                days_done: symbol_report.days_written
                    + symbol_report.days_skipped
                    + symbol_report.days_failed,
                days_total: total,
                bytes: symbol_report.bytes,
            });
            day -= 86_400_000;
        }
        // The year the store keeps: what is older than it goes now.
        store.prune(symbol, now_ms - history_days() * 86_400_000);
        report.symbols.push(symbol_report);
    }
    report
}

/// Fetches one day into the store, an empty marker where the datafeed has no file (a date
/// before the instrument listed answers 404; a day the market never opened answers an empty
/// body and is stored as it stands). Returns the bytes written.
fn fetch_day(
    fetch: &Arc<dyn Fetch>,
    store: &Store,
    symbol: &str,
    day_ms: i64,
    now_ms: i64,
) -> Result<u64, ProviderError> {
    let url = datafeed::day_url(symbol, day_ms, now_ms);
    let body = match fetch.get(&url, &datafeed::headers()) {
        Ok(body) => body,
        Err(datafeed::FeedError::Missing) => datafeed::EMPTY_DAY.to_owned(),
        Err(error) => return Err(datafeed::provider_error(error)),
    };
    store.write_day(symbol, day_ms, &body).map_err(|error| {
        ProviderError::new(
            degenview_market_core::DataSource::Dukascopy,
            degenview_market::error::ErrorKind::Transport(
                degenview_market::ports::http::Error::Network(error.to_string()),
            ),
        )
    })?;
    Ok(body.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::offline::tests::FakeFeed;
    use std::time::SystemTime;
    use std::time::UNIX_EPOCH;

    fn temp_store(name: &str) -> (Store, std::path::PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("offline-job-{name}-{nanos}"));
        let _ = std::fs::remove_dir_all(&root);
        (Store::at(root.clone()), root)
    }

    const DAY: i64 = 1_749_081_600_000; // 2025-06-05

    #[test]
    fn a_year_is_written_day_by_day_and_the_oldest_goes() {
        let (store, root) = temp_store("year");
        let feed = Arc::new(FakeFeed::default());
        let fetch: Arc<dyn Fetch> = feed.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let seen = std::cell::RefCell::new(Vec::new());
        let report = run(
            &["EURUSD".to_owned()],
            &store,
            &fetch,
            &cancel,
            &|progress| {
                seen.borrow_mut()
                    .push((progress.days_done, progress.days_total))
            },
            DAY + 86_400_000,
            Duration::ZERO,
        );
        assert_eq!(report.symbols[0].days_written, 365);
        assert_eq!(seen.borrow().last().expect("progress").0, 365);
        // The store holds the year: today through364 days back, nothing older.
        let (days, bytes) = store.stats("EURUSD");
        assert_eq!(days, 365);
        assert!(bytes > 0);
        assert!(
            store
                .read_day("EURUSD", DAY + 86_400_000 - 365 * 86_400_000)
                .is_none()
        );
        let _ = root;
    }

    #[test]
    fn days_already_held_are_not_fetched_again() {
        let (store, root) = temp_store("resume");
        for back in 0..365 {
            store
                .write_day("XAUUSD", DAY - back * 86_400_000, datafeed::EMPTY_DAY)
                .expect("written");
        }
        let feed = Arc::new(FakeFeed::default());
        let fetch: Arc<dyn Fetch> = feed.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let report = run(
            &["XAUUSD".to_owned()],
            &store,
            &fetch,
            &cancel,
            &|_| {},
            DAY,
            Duration::ZERO,
        );
        // The held day counts as skipped; today (the held one) is still fetched again.
        assert_eq!(report.symbols[0].days_skipped, 364);
        assert_eq!(report.symbols[0].days_written, 1);
        assert_eq!(feed.asked().len(), 1);
        let _ = root;
    }

    #[test]
    fn a_date_before_the_instrument_listed_is_kept_as_an_empty_day() {
        let (store, root) = temp_store("listed");
        let feed = Arc::new(FakeFeed::default());
        let fetch: Arc<dyn Fetch> = feed.clone();
        // The datafeed answers 404 for dates before the instrument listed.
        feed.replies.lock().expect("a lock").insert(
            datafeed::day_url("EURUSD", DAY, DAY),
            Err(datafeed::FeedError::Missing),
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let report = run(
            &["EURUSD".to_owned()],
            &store,
            &fetch,
            &cancel,
            &|_| {},
            DAY,
            Duration::ZERO,
        );
        assert_eq!(
            report.symbols[0].days_written, 365,
            "the marker counts as handled"
        );
        assert_eq!(
            store.read_day("EURUSD", DAY).expect("the day"),
            datafeed::EMPTY_DAY
        );
        let _ = root;
    }

    #[test]
    fn a_failure_is_counted_and_the_rest_of_the_year_still_runs() {
        let (store, root) = temp_store("failure");
        let feed = Arc::new(FakeFeed::default());
        let fetch: Arc<dyn Fetch> = feed.clone();
        feed.replies.lock().expect("a lock").insert(
            datafeed::day_url("EURUSD", DAY - 86_400_000, DAY),
            Err(datafeed::FeedError::Status(500)),
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let report = run(
            &["EURUSD".to_owned()],
            &store,
            &fetch,
            &cancel,
            &|_| {},
            DAY,
            Duration::ZERO,
        );
        assert_eq!(report.days_failed(), 1);
        assert_eq!(report.days_written(), 364);
        assert!(report.symbols[0].first_error.is_some());
        let _ = root;
    }

    #[test]
    fn cancelling_stops_between_days() {
        let (store, root) = temp_store("cancel");
        let feed = Arc::new(FakeFeed::default());
        let fetch: Arc<dyn Fetch> = feed.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_at = cancel.clone();
        let report = run(
            &["EURUSD".to_owned()],
            &store,
            &fetch,
            &cancel,
            &|progress| {
                if progress.days_done >= 3 {
                    cancel_at.store(true, Ordering::Relaxed);
                }
            },
            DAY,
            Duration::ZERO,
        );
        assert!(report.cancelled);
        assert!(report.days_written() < 365);
        let _ = root;
    }

    #[test]
    fn markets_are_downloaded_in_the_order_they_are_given() {
        let (_store, root) = temp_store("order");
        let feed = Arc::new(FakeFeed::default());
        let fetch: Arc<dyn Fetch> = feed.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let symbols = vec!["XAUUSD".to_owned(), "EURUSD".to_owned()];
        let report = run(
            &symbols,
            &Store::at(root.clone()),
            &fetch,
            &cancel,
            &|_| {},
            DAY,
            Duration::ZERO,
        );
        let order: Vec<&str> = report
            .symbols
            .iter()
            .map(|entry| entry.symbol.as_str())
            .collect();
        assert_eq!(order, ["XAUUSD", "EURUSD"]);
        let _ = root;
    }
}
