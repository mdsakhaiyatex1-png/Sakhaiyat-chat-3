//! Where the year of candles lives: one raw datafeed file per market per UTC day under the
//! app's data folder, read back into candles and cut down to the year the app keeps.

use super::datafeed;
#[cfg(test)]
use super::datafeed::EMPTY_DAY;
use degenview_market::error::ProviderError;
use degenview_market_core::Kline;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The file extension the stored answers keep: the raw JSON body, nothing rewritten.
const EXTENSION: &str = "json";

pub struct Store {
    /// `None` when the operating system gave the app no data folder: nothing can be kept.
    root: Option<PathBuf>,
}

impl Store {
    /// The store under the app's data folder.
    pub fn new() -> Self {
        Self {
            root: crate::paths::data_dir().map(|dir| dir.join("offline")),
        }
    }

    /// A store in `root`, for a test.
    #[cfg(test)]
    pub fn at(root: PathBuf) -> Self {
        Self {
            root: Some(root.join("offline")),
        }
    }

    /// The file holding `day_ms`'s minutes of `symbol`, when the store has a folder.
    fn path(&self, symbol: &str, day_ms: i64) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        let days = day_ms.div_euclid(86_400_000);
        let (year, month, day) = degenview_market_core::calendar::civil_from_days(days);
        Some(
            root.join(symbol)
                .join(format!("{year:04}"))
                .join(format!("{month:02}"))
                .join(format!("{day:02}.{EXTENSION}")),
        )
    }

    /// The stored body of one day, `None` when it was never downloaded (or the store has no
    /// folder). A day known to hold no candles is the marker, which reads back as no candles.
    pub fn read_day(&self, symbol: &str, day_ms: i64) -> Option<String> {
        let path = self.path(symbol, day_ms)?;
        fs::read_to_string(path).ok()
    }

    /// Remembers a day's answer under its market.
    pub fn write_day(&self, symbol: &str, day_ms: i64, body: &str) -> io::Result<()> {
        let path = self
            .path(symbol, day_ms)
            .ok_or_else(|| io::Error::other("the data folder is unavailable"))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, body)
    }

    /// The candles of every day of `[start_ms, end_ms)` the store holds, oldest first. A day the
    /// store does not hold is left for the caller to fill (or, with the app offline, left out).
    pub fn read_window(
        &self,
        symbol: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Vec<Kline>, ProviderError> {
        let mut candles = Vec::new();
        let mut day = start_ms.div_euclid(86_400_000) * 86_400_000;
        while day < end_ms {
            if let Some(body) = self.read_day(symbol, day) {
                // A day file a run left half-written answers nothing: it is skipped, so one
                // bad file cannot fail every window it sits in — with the network down the
                // rest of the window still serves the charts and their indicators, and the
                // refresh rewrites the running day the next time the network answers.
                if let Ok(candles_of_the_day) = datafeed::decode_day(&body, day) {
                    candles.extend(candles_of_the_day);
                }
            }
            day += 86_400_000;
        }
        Ok(candles)
    }

    /// The days of `[start_ms, end_ms)` the store does not hold, oldest first: what a live run
    /// must fetch to answer without a hole.
    pub fn missing_days(&self, symbol: &str, start_ms: i64, end_ms: i64) -> Vec<i64> {
        let mut missing = Vec::new();
        let mut day = start_ms.div_euclid(86_400_000) * 86_400_000;
        while day < end_ms {
            if self.path(symbol, day).is_some_and(|path| !path.exists()) {
                missing.push(day);
            }
            day += 86_400_000;
        }
        missing
    }

    /// Every day file of `symbol` older than `cutoff_ms` is deleted: the app keeps one year and
    /// the oldest of it goes as new days arrive.
    pub fn prune(&self, symbol: &str, cutoff_ms: i64) -> usize {
        let Some(root) = self.root.as_ref() else {
            return 0;
        };
        let cutoff_day = cutoff_ms.div_euclid(86_400_000) * 86_400_000;
        let mut removed = 0;
        let Ok(years) = fs::read_dir(root.join(symbol)) else {
            return 0;
        };
        for year in years.flatten() {
            let Ok(months) = fs::read_dir(year.path()) else {
                continue;
            };
            for month in months.flatten() {
                let Ok(days) = fs::read_dir(month.path()) else {
                    continue;
                };
                for day in days.flatten() {
                    let Some(day_ms) = day_ms_of(&day.path()) else {
                        continue;
                    };
                    if day_ms < cutoff_day && fs::remove_file(day.path()).is_ok() {
                        removed += 1;
                    }
                }
            }
        }
        removed
    }

    /// What is stored for one market: the days held and their bytes.
    pub fn stats(&self, symbol: &str) -> (usize, u64) {
        let Some(root) = self.root.as_ref() else {
            return (0, 0);
        };
        let mut days = 0;
        let mut bytes = 0;
        for year in fs::read_dir(root.join(symbol))
            .into_iter()
            .flatten()
            .flatten()
        {
            for month in fs::read_dir(year.path()).into_iter().flatten().flatten() {
                for day in fs::read_dir(month.path()).into_iter().flatten().flatten() {
                    if day
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == EXTENSION)
                        && let Ok(meta) = day.metadata()
                    {
                        days += 1;
                        bytes += meta.len();
                    }
                }
            }
        }
        (days, bytes)
    }

    /// Every market under the store, with its days and bytes.
    pub fn all_stats(&self) -> Vec<(String, usize, u64)> {
        let Some(root) = self.root.as_ref() else {
            return Vec::new();
        };
        let mut markets: Vec<(String, usize, u64)> = fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| {
                let symbol = entry.file_name().to_str()?.to_owned();
                let (days, bytes) = self.stats(&symbol);
                Some((symbol, days, bytes))
            })
            .collect();
        markets.sort();
        markets
    }
}

/// The day a stored file holds, read back out of its `YYYY/MM/DD.json` path.
fn day_ms_of(path: &Path) -> Option<i64> {
    let day: i64 = path.file_stem()?.to_str()?.parse().ok()?;
    let month: i64 = path.parent()?.file_name()?.to_str()?.parse().ok()?;
    let year: i64 = path
        .parent()?
        .parent()?
        .file_name()?
        .to_str()?
        .parse()
        .ok()?;
    Some(degenview_market_core::calendar::days_from_civil(year, month, day) * 86_400_000)
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_store(name: &str) -> (Store, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("offline-store-{name}-{nanos}"));
        let _ = fs::remove_dir_all(&root);
        (Store::at(root.clone()), root)
    }

    const DAY: i64 = 1_749_081_600_000; // 2025-06-05

    #[test]
    fn a_day_written_is_read_back_as_the_candles_it_holds() {
        let (store, root) = temp_store("roundtrip");
        let body = r#"{"timestamp":1749081600000,"multiplier":1.0E-5,
            "open":1.1,"high":1.2,"low":1.0,"close":1.15,"shift":60000,
            "times":[0,1],"opens":[0,1],"highs":[0,0],"lows":[0,0],"closes":[0,0],
            "volumes":[1.0,2.0]}"#;
        store.write_day("EURUSD", DAY, body).expect("written");
        let candles = store
            .read_window("EURUSD", DAY, DAY + 86_400_000)
            .expect("read");
        assert_eq!(candles.len(), 2);
        assert_eq!(candles[0].open_time, DAY);
        assert_eq!(candles[1].open_time, DAY + 60_000);
        let (days, bytes) = store.stats("EURUSD");
        assert_eq!(days, 1);
        assert!(bytes > 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_window_counts_the_days_it_does_not_hold() {
        let (store, root) = temp_store("missing");
        store.write_day("XAUUSD", DAY, EMPTY_DAY).expect("written");
        let missing = store.missing_days("XAUUSD", DAY - 86_400_000, DAY + 3 * 86_400_000);
        assert_eq!(
            missing,
            [DAY - 86_400_000, DAY + 86_400_000, DAY + 2 * 86_400_000]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pruning_keeps_the_year_and_takes_what_is_older() {
        let (store, root) = temp_store("prune");
        let old = DAY - 400 * 86_400_000;
        let recent = DAY - 10 * 86_400_000;
        store.write_day("EURUSD", old, EMPTY_DAY).expect("written");
        store
            .write_day("EURUSD", recent, EMPTY_DAY)
            .expect("written");
        let removed = store.prune("EURUSD", DAY - 365 * 86_400_000);
        assert_eq!(removed, 1);
        assert!(store.read_day("EURUSD", old).is_none());
        assert!(store.read_day("EURUSD", recent).is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn markets_are_listed_with_what_they_hold() {
        let (store, root) = temp_store("list");
        store.write_day("EURUSD", DAY, EMPTY_DAY).expect("written");
        store.write_day("XAUUSD", DAY, EMPTY_DAY).expect("written");
        let all = store.all_stats();
        assert_eq!(
            all.iter()
                .map(|(symbol, ..)| symbol.as_str())
                .collect::<Vec<_>>(),
            ["EURUSD", "XAUUSD"]
        );
        assert!(all.iter().all(|(_, days, _)| *days == 1));
        let _ = fs::remove_dir_all(&root);
    }
}
