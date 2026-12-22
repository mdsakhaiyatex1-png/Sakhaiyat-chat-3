//! The offline-first candle history a venue reads through: the local store first, the network to
//! fill what it lacks while the app runs live, and the live overlay on top. The venue names no
//! store and no host of its own; this port is how the datafeed and the saved files are reached,
//! and a test hands it canned candles instead.

use crate::error::ProviderError;
use degenview_market_core::market::quote::SourceQuote;
use degenview_market_core::{Kline, Timeframe};

pub trait History: Send + Sync {
    /// Up to `limit` candles of length `base`, oldest first: the newest ones when `before` is
    /// `None`, otherwise those that open before it (exclusive, in milliseconds). The store is
    /// asked first; while the app runs live the network fills what the store lacks.
    fn page(
        &self,
        symbol: &str,
        base: Timeframe,
        limit: usize,
        before: Option<i64>,
        now_ms: i64,
    ) -> Result<Vec<Kline>, ProviderError>;

    /// The watchlist price of a market: its last close and the close of the trading day before
    /// it, read from what is stored. `None` when nothing is stored for the market.
    fn quote(&self, symbol: &str, now_ms: i64) -> Option<SourceQuote>;
}
