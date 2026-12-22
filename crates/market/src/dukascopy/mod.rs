//! Dukascopy: the datafeed's saved files first (a year of minute, hour and day candles on this
//! computer), the network to fill what they lack while the app runs live, and the newest minutes
//! over the top. The venue itself names none of that: it plans through [`crate::ports::history::History`],
//! which the app builds on the store, the datafeed and the optional Exness live overlay.

mod quotes;
mod search;
#[cfg(test)]
mod tests;

pub use search::{INSTRUMENTS, Instrument, instrument_of};

use super::kline_endpoint::{self, KlineEndpoint};
use super::paging::Paging;
use super::ports::clock::Clock;
use super::ports::context::MarketContext;
use super::ports::history::History;
use super::venue::Venue;
use super::venue::candles::{CandleRequest, CandleSource, Candles};
use super::venue::info::{Caching, VenueInfo};
use super::venue::quotes::QuoteSource;
use super::venue::search::SymbolSearch;
use degenview_market_core::{DataSource, Kline, Timeframe};
use std::sync::Arc;
use std::time::Duration;

/// One year of history, the cap the store keeps and the reach every request is cut to.
pub const HISTORY_DAYS: i64 = 365;

const DAY_MS: i64 = 86_400_000;

/// How long a series is served from memory before its tail is patched with a small request: the
/// store makes even a full refresh cheap, so charts stay close to live without a socket.
const FRESH: Duration = Duration::from_secs(5);

pub struct Dukascopy {
    clock: Arc<dyn Clock>,
    history: Arc<dyn History>,
}

impl Dukascopy {
    pub fn new(context: &MarketContext) -> Self {
        Self {
            clock: context.clock.clone(),
            history: context.history.clone(),
        }
    }
}

static INFO: VenueInfo = VenueInfo {
    id: DataSource::Dukascopy,
    caching: Caching::Always(FRESH),
    pace: None,
};

impl Venue for Dukascopy {
    fn info(&self) -> &'static VenueInfo {
        &INFO
    }

    fn candles(&self) -> Candles<'_> {
        Candles::Ranged(self)
    }

    fn search(&self) -> &dyn SymbolSearch {
        self
    }

    fn quotes(&self) -> Option<&dyn QuoteSource> {
        Some(self)
    }
}

impl CandleSource for Dukascopy {
    fn fetch_candles(&self, request: &CandleRequest<'_>) -> Result<Vec<Kline>, ProviderError> {
        kline_endpoint::candles(
            &Endpoint { venue: self },
            self.clock.now_ms(),
            request,
        )
    }
}

use crate::error::ProviderError;

/// The store behind the shared page loop: pages come from the history port, and the reach is the
/// one year the store keeps.
struct Endpoint<'a> {
    venue: &'a Dukascopy,
}

impl KlineEndpoint for Endpoint<'_> {
    const SOURCE: DataSource = DataSource::Dukascopy;
    /// A page of stored files is cheap; the reach below is what actually bounds a request.
    const PAGING: Paging = Paging {
        page: 20_000,
        max_candles: 600_000,
        pause: Duration::ZERO,
    };

    fn page(
        &self,
        id: &str,
        base: Timeframe,
        limit: usize,
        before: Option<i64>,
    ) -> Result<Vec<Kline>, ProviderError> {
        self.venue
            .history
            .page(id, base, limit, before, self.venue.clock.now_ms())
    }

    fn reach(&self, base: Timeframe, before_ms: i64) -> usize {
        let oldest = self.venue.clock.now_ms() - HISTORY_DAYS * DAY_MS;
        before_ms.saturating_sub(oldest).max(0) as usize / base.nominal_ms().max(1) as usize
    }
}
