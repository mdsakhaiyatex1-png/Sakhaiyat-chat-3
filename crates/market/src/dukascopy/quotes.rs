//! Dukascopy's watchlist prices: the last close stored for each market, read through the history
//! port, so a row prices itself the same way the chart does — offline from the store, and as
//! current as the store's newest minute while the app runs live.

use super::Dukascopy;
use crate::error::ProviderError;
use crate::venue::quotes::{Fetched, QuoteRequest, QuoteSource};
use degenview_market_core::exchange::Market;
use std::collections::HashMap;

impl QuoteSource for Dukascopy {
    fn batch_size(&self, _: Market) -> usize {
        50
    }

    fn fetch_quotes(&self, _: Market, requests: &[QuoteRequest]) -> Result<Fetched, ProviderError> {
        let now = self.clock.now_ms();
        let mut quotes = HashMap::new();
        for request in requests {
            let id = request.symbol.as_str();
            if !super::search::INSTRUMENTS
                .iter()
                .any(|market| market.id == id)
            {
                continue;
            }
            if let Some(quote) = self.history.quote(id, now) {
                quotes.insert(id.to_owned(), quote);
            }
        }
        Ok(Fetched::from_quotes(quotes))
    }
}
