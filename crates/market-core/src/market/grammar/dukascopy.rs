//! Dukascopy writes base and quote together in capitals, `EURUSD`, `XAUUSD`. A person may type
//! the pair with any separator (`EUR/USD`, `eur-usd`); the id the venue takes has none.

use super::{SymbolGrammar, head_of, split_at_known_quote};

pub struct Grammar;

impl SymbolGrammar for Grammar {
    fn id(&self, symbol: &str) -> String {
        symbol
            .to_uppercase()
            .replace(['/', '-', ' ', '_'], "")
    }

    fn display(&self, symbol: &str) -> String {
        self.id(symbol)
    }

    fn base_asset(&self, symbol: &str) -> String {
        let upper = self.id(symbol);
        split_at_known_quote(&upper)
            .map(|(base, _)| base.to_owned())
            .unwrap_or_else(|| head_of(&upper).to_owned())
    }

    fn quote_asset(&self, symbol: &str) -> Option<String> {
        let upper = self.id(symbol);
        split_at_known_quote(&upper).map(|(_, quote)| quote.to_owned())
    }

    fn split_pair<'a>(&self, symbol: &'a str) -> Option<(&'a str, &'static str)> {
        split_at_known_quote(symbol)
    }

    fn pair_symbol(&self, base: &str, quote: &str) -> Option<String> {
        Some(format!("{base}{quote}"))
    }
}
