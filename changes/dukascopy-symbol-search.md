# Dukascopy in the symbol picker

The picker never asked Dukascopy: `PROVIDERS` stopped at Oanda, so a search for
`XAUUSD` listed only Binance's perpetuals and DEXScreener pools while the offline
datafeed's own market — the one the Downloads page offers — had no row to pick.

- `PROVIDERS` gains `DataSource::Dukascopy` (12 venues): it joins the **All** tab
  and the venue pull-down, and the **Forex** tab now searches Oanda and Dukascopy
  together. Crypto stays crypto (Dukascopy is excluded there as Alpaca and Oanda
  are).
- The provider itself is the venue's local `INSTRUMENTS` list — the same twelve
  markets the download page offers, answered with no request — so the row appears
  with live data off.
- `market_kind` calls it Forex (with Oanda) and the Description column names both
  sides (`Gold / US Dollar`), the way a forex pair is named.
- Picking a hit charts it through the venue's `History` port, i.e. the offline
  store: a downloaded `XAUUSD` opens straight onto its candles.

Tests: scope coverage and the Forex venue list in `search.rs`; the no-results
strings in `tests.rs` now name Dukascopy among the venues searched.
