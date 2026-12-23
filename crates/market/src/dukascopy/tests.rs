//! What the Dukascopy venue answers without a store behind it: its capabilities, and that pages
//! and quotes go through the history port.

use super::Dukascopy;
use crate::error::{ErrorKind, ProviderError};
use crate::ports::fakes::{FakeHistory, Rig};
use crate::venue::Venue;
use crate::venue::candles::{CandleRequest, CandleSource, Span, TAIL_LIMIT};
use crate::venue::quotes::{QuoteRequest, QuoteSource};
use degenview_market_core::market::quote::{SourceQuote, VolumeKind};
use degenview_market_core::{DataSource, Kline, Timeframe, VenueSymbol};

fn venue(rig: &Rig) -> Dukascopy {
    Dukascopy::new(&rig.context())
}

fn candle(open_time: i64) -> Kline {
    Kline {
        open_time,
        close_time: open_time + 59_999,
        open: 1.1,
        high: 1.2,
        low: 1.0,
        close: 1.15,
        volume: 10.0,
    }
}

#[test]
fn it_serves_ranges_and_prices_but_no_socket() {
    let rig = Rig::new();
    let venue = venue(&rig);
    assert_eq!(venue.info().id, DataSource::Dukascopy);
    assert!(venue.candles().serves_ranges());
    assert!(venue.candle_stream().is_none());
    assert!(venue.quotes().is_some());
    assert!(venue.trending().is_none());
}

#[test]
fn every_supported_market_is_found_by_search_without_a_request() {
    let rig = Rig::new();
    let hits = venue(&rig).search().search_tickers("eur").expect("search");
    let symbols: Vec<&str> = hits.hits.iter().map(|hit| hit.symbol.as_str()).collect();
    assert!(symbols.contains(&"EURUSD"), "{symbols:?}");
    assert!(symbols.contains(&"EURGBP"), "{symbols:?}");
    assert!(symbols.contains(&"EURJPY"), "{symbols:?}");
    let asked = rig.http.urls();
    assert!(asked.is_empty(), "{asked:?}");
}

#[test]
fn a_page_of_candles_comes_from_the_history_port() {
    let rig = Rig::new();
    let noon = Rig::NOON;
    rig.history.set_candles(
        "EURUSD",
        (0..10).map(|i| candle(noon - i * 60_000)).collect(),
    );
    let symbol = VenueSymbol::new(DataSource::Dukascopy, "EURUSD");
    let candles = venue(&rig)
        .fetch_candles(&CandleRequest::latest(&symbol, Timeframe::MINUTE_1, 5))
        .expect("candles");
    assert_eq!(candles.len(), 5);
    // The canned set holds the minute that opens now, so the newest five end with it.
    assert_eq!(candles[4].open_time, noon);
    let asked = rig.history.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, "EURUSD");
    assert_eq!(asked[0].1, Timeframe::MINUTE_1);
    assert!(asked[0].3.is_none(), "the newest page has no cursor");
}

#[test]
fn a_tail_request_is_a_small_page_of_the_newest() {
    let rig = Rig::new();
    let noon = Rig::NOON;
    rig.history.set_candles(
        "XAUUSD",
        (0..50).map(|i| candle(noon - i * 60_000)).collect(),
    );
    let symbol = VenueSymbol::new(DataSource::Dukascopy, "XAUUSD");
    let candles = venue(&rig)
        .fetch_candles(&CandleRequest::latest(
            &symbol,
            Timeframe::MINUTE_1,
            TAIL_LIMIT as usize,
        ))
        .expect("candles");
    assert_eq!(candles.len(), TAIL_LIMIT as usize);
    assert_eq!(
        candles[0].open_time,
        noon - (TAIL_LIMIT as i64 - 1) * 60_000
    );
}

#[test]
fn a_timeframe_no_fold_reaches_is_refused_without_a_page() {
    let rig = Rig::new();
    let symbol = VenueSymbol::new(DataSource::Dukascopy, "EURUSD");
    let error = venue(&rig)
        .fetch_candles(&CandleRequest::latest(&symbol, Timeframe::SECOND_1, 10))
        .unwrap_err();
    assert_eq!(
        error.kind,
        ErrorKind::Unsupported {
            timeframe: Timeframe::SECOND_1
        }
    );
    assert!(rig.history.asked().is_empty());
}

#[test]
fn quotes_are_the_stored_closes_of_markets_it_lists() {
    let rig = Rig::new();
    let noon = Rig::NOON;
    rig.history.set_quote(
        "EURUSD",
        SourceQuote {
            price: 1.105,
            previous_day_price: Some(1.101),
            volume_24h: None,
            volume_kind: Some(VolumeKind::Base),
            timestamp_ms: Some(noon),
        },
    );
    let fetched = venue(&rig)
        .fetch_quotes(
            Market::Spot,
            &[
                QuoteRequest::plain(DataSource::Dukascopy, "EURUSD"),
                QuoteRequest::plain(DataSource::Dukascopy, "NOTAMARKET"),
            ],
        )
        .expect("quotes");
    assert_eq!(fetched.outcome.quotes.len(), 1);
    assert_eq!(fetched.outcome.quotes["EURUSD"].price, 1.105);
    // A market it does not list is not answered, and nothing failed.
    assert!(fetched.outcome.failed.is_empty());
}

use degenview_market_core::exchange::Market;

#[test]
fn a_failed_page_is_the_answer() {
    let rig = Rig::new();
    rig.history
        .fail_with(DataSource::Dukascopy, ErrorKind::NoData);
    let symbol = VenueSymbol::new(DataSource::Dukascopy, "EURUSD");
    let error = venue(&rig)
        .fetch_candles(&CandleRequest::latest(&symbol, Timeframe::MINUTE_1, 5))
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NoData);
}

#[test]
fn a_between_span_pages_back_through_the_port() {
    let rig = Rig::new();
    let noon = Rig::NOON;
    rig.history.set_candles(
        "EURUSD",
        (0..300).map(|i| candle(noon - i * 60_000)).collect(),
    );
    let symbol = VenueSymbol::new(DataSource::Dukascopy, "EURUSD");
    let start = noon - 100 * 60_000;
    let candles = venue(&rig)
        .fetch_candles(&CandleRequest::between(
            &symbol,
            Timeframe::MINUTE_1,
            start,
            noon + 1,
            50,
        ))
        .expect("candles");
    assert_eq!(candles.len(), 50);
    assert_eq!(candles[49].open_time, noon, "the end of the range is open");
    assert!(
        candles
            .windows(2)
            .all(|pair| pair[0].open_time < pair[1].open_time)
    );
    let asked = rig.history.asked();
    assert!(asked.iter().any(|(_, _, _, before)| before.is_some()));
}

#[test]
fn span_and_tail_constants_are_what_the_store_is_asked_for() {
    // The store is asked through the same span types every other venue answers.
    let symbol = VenueSymbol::new(DataSource::Dukascopy, "EURUSD");
    let request = CandleRequest::between(&symbol, Timeframe::DAY_1, 0, 1, 10);
    assert!(matches!(request.span, Span::Between { .. }));
}
