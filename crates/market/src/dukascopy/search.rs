//! Dukascopy's markets: the majors and the two metals the datafeed charts, listed here so search
//! and the downloads page offer the same set with no request to know it.

use super::Dukascopy;
use crate::catalog::search::{self, ListedMarket};
use crate::error::{ErrorKind, ProviderError};
use crate::venue::search::{Found, SymbolSearch};
use degenview_market_core::DataSource;
use std::sync::Arc;

/// One market the datafeed serves: its id, the two sides it trades and their names.
#[derive(Clone, Copy)]
pub struct Instrument {
    /// The id the venue takes and search matches on, `EURUSD`.
    pub id: &'static str,
    pub base: &'static str,
    pub quote: &'static str,
    /// The base asset's name, for the hit's label.
    pub base_name: &'static str,
    pub quote_name: &'static str,
}

/// Every market Dukascopy candles are downloaded for and searched by.
pub const INSTRUMENTS: [Instrument; 12] = [
    Instrument {
        id: "XAUUSD",
        base: "XAU",
        quote: "USD",
        base_name: "Gold",
        quote_name: "US Dollar",
    },
    Instrument {
        id: "EURUSD",
        base: "EUR",
        quote: "USD",
        base_name: "Euro",
        quote_name: "US Dollar",
    },
    Instrument {
        id: "GBPUSD",
        base: "GBP",
        quote: "USD",
        base_name: "British Pound",
        quote_name: "US Dollar",
    },
    Instrument {
        id: "USDJPY",
        base: "USD",
        quote: "JPY",
        base_name: "US Dollar",
        quote_name: "Japanese Yen",
    },
    Instrument {
        id: "USDCHF",
        base: "USD",
        quote: "CHF",
        base_name: "US Dollar",
        quote_name: "Swiss Franc",
    },
    Instrument {
        id: "USDCAD",
        base: "USD",
        quote: "CAD",
        base_name: "US Dollar",
        quote_name: "Canadian Dollar",
    },
    Instrument {
        id: "AUDUSD",
        base: "AUD",
        quote: "USD",
        base_name: "Australian Dollar",
        quote_name: "US Dollar",
    },
    Instrument {
        id: "NZDUSD",
        base: "NZD",
        quote: "USD",
        base_name: "New Zealand Dollar",
        quote_name: "US Dollar",
    },
    Instrument {
        id: "EURGBP",
        base: "EUR",
        quote: "GBP",
        base_name: "Euro",
        quote_name: "British Pound",
    },
    Instrument {
        id: "EURJPY",
        base: "EUR",
        quote: "JPY",
        base_name: "Euro",
        quote_name: "Japanese Yen",
    },
    Instrument {
        id: "GBPJPY",
        base: "GBP",
        quote: "JPY",
        base_name: "British Pound",
        quote_name: "Japanese Yen",
    },
    Instrument {
        id: "XAGUSD",
        base: "XAG",
        quote: "USD",
        base_name: "Silver",
        quote_name: "US Dollar",
    },
];

impl ListedMarket for Instrument {
    const SOURCE: DataSource = DataSource::Dukascopy;

    fn id(&self) -> &str {
        self.id
    }

    fn sides(&self) -> Option<(&str, &str)> {
        Some((self.base, self.quote))
    }

    fn names(&self) -> (Option<&str>, Option<&str>) {
        (Some(self.base_name), Some(self.quote_name))
    }
}

impl SymbolSearch for Dukascopy {
    fn search_tickers(&self, query: &str) -> Result<Found, ProviderError> {
        search::find(query, || Ok(Arc::new(INSTRUMENTS.to_vec())))
    }
}

/// The instrument an id names, or nothing when the id is not one the venue serves.
pub fn instrument_of(id: &str) -> Result<&'static Instrument, ProviderError> {
    Ok(INSTRUMENTS
        .iter()
        .find(|instrument| instrument.id.eq_ignore_ascii_case(id))
        .ok_or_else(|| ProviderError::new(DataSource::Dukascopy, ErrorKind::UnknownSymbol))?)
}
