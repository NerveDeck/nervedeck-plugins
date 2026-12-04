//! Finance: crypto (CoinGecko, no account) and stocks, ETFs, indices and forex (Yahoo Finance, no
//! account; Finnhub with the user's key as the fallback). Ticker keys with a change and a sparkline,
//! and a watchlist dial.

mod market;

use nervedeck_sdk::stream_deck::system;
use market::Quote;
use plugin_kit::{context, Act, Error, Plugin, Result, Show, Value};
use std::collections::HashMap;
use std::sync::Mutex;

const MAX_ITEMS: usize = 16;

/// Where each Watchlist Dial key was last turned to (instance id → item index).
static DIAL: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

fn dial_pos(instance: &str) -> usize {
    DIAL.lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(instance).copied())
        .unwrap_or(0)
}

/// One watched thing: a coin or a Yahoo symbol.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    Coin(String),
    Stock(String),
}

impl Item {
    fn quote(&self, vs: &str, week: bool) -> Result<Quote> {
        match self {
            Item::Coin(c) => market::crypto(c, vs, week),
            Item::Stock(s) => market::stock(s, week),
        }
    }
    fn name(&self) -> String {
        match self {
            Item::Coin(c) | Item::Stock(c) => c.to_uppercase(),
        }
    }
}

fn list(text: &str) -> Vec<String> {
    text.split([',', '\n', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// The watchlist an action's inputs name: coins first, then stocks.
fn watchlist(inputs: &Value) -> Vec<Item> {
    let s = |k: &str| inputs[k].as_str().unwrap_or("").to_string();
    let mut items: Vec<Item> = list(&s("coins"))
        .into_iter()
        .map(|c| Item::Coin(c.to_lowercase()))
        .collect();
    items.extend(
        list(&s("stocks"))
            .into_iter()
            .map(|c| Item::Stock(c.to_uppercase())),
    );
    let mut seen = Vec::new();
    items.retain(|i| {
        !seen.contains(i) && {
            seen.push(i.clone());
            true
        }
    });
    items.truncate(MAX_ITEMS);
    items
}

/// Register a watchlist's coins so one CoinGecko call fetches them all.
fn want_all(items: &[Item], vs: &str) {
    let coins: Vec<String> = items
        .iter()
        .filter_map(|i| {
            if let Item::Coin(c) = i {
                Some(c.clone())
            } else {
                None
            }
        })
        .collect();
    market::want(&coins, vs);
}

fn currency(inputs: &Value) -> String {
    inputs["currency"]
        .as_str()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .unwrap_or("usd")
        .to_lowercase()
}

fn week(inputs: &Value) -> bool {
    inputs["span"] == "week"
}

/// The ticker's item: one coin or one symbol.
fn ticker_item(inputs: &Value) -> Item {
    let sym = inputs["symbol"].as_str().unwrap_or("").trim().to_string();
    if inputs["market"] == "stock" {
        Item::Stock(sym.to_uppercase())
    } else {
        Item::Coin(sym.to_lowercase())
    }
}

/// "BTC ▼1.69%\n$63,491\n▂▃▅▇▆▄▃▂▁▂". On a dial the value is the price and the change.
fn tile(q: &Quote) -> Show {
    let price = market::price_with(q.price, &q.currency, q.decimals);
    let mut title = format!("{} {}\n{price}", q.symbol, market::change(q.change));
    let line = market::sparkline(&q.points, 10);
    if !line.is_empty() {
        title.push('\n');
        title.push_str(&line);
    }
    Show {
        value: Some(format!("{} {price}", q.symbol).trim().to_string()),
        image: Some(format!("icons/keys/{}", market::trend_icon(q.change))),
        ..Show::title(title.trim())
    }
}

/// A problem (unknown symbol, no network, rate limit) shows on the key itself.
fn quoted(item: &Item, s: &Value) -> Result<Show> {
    Ok(item.quote(&currency(s), week(s)).map(|q| tile(&q)).unwrap_or_else(|e| Show {
        value: Some(format!("{}: {}", item.name(), e.message())),
        image: Some("icons/keys/circle-alert".into()),
        ..Show::title(format!("{}\n{}", item.name(), e.message()).trim())
    }))
}

/// Open the coin's / symbol's page.
fn open(item: &Item, s: &Value) -> Result {
    system::open_url(&item.quote(&currency(s), week(s))?.url);
    Ok(())
}

fn ticker() -> Act {
    Act::default().press(|s| open(&ticker_item(s), s)).show(market::STOCK_TTL, |s| quoted(&ticker_item(s), s))
}

/// The watchlist item a dial is turned to, with the whole list.
fn shown(s: &Value) -> Result<(usize, Vec<Item>)> {
    let items = watchlist(s);
    if items.is_empty() {
        return Err(Error::msg("Add coins or symbols to the watchlist"));
    }
    want_all(&items, &currency(s));
    Ok((dial_pos(context(s)).min(items.len() - 1), items))
}

fn watchlist_dial() -> Act {
    Act::default()
        .turn(|s, ticks| {
            let (at, items) = shown(s)?;
            let next = (at as i64 + ticks.signum()).clamp(0, items.len() as i64 - 1) as usize;
            DIAL.lock().unwrap().get_or_insert_with(HashMap::new).insert(context(s).to_string(), next);
            Ok(())
        })
        .press(|s| {
            let (at, items) = shown(s)?;
            open(&items[at], s)
        })
        .show(market::STOCK_TTL, |s| match shown(s) {
            Ok((at, items)) => quoted(&items[at], s),
            Err(e) => Ok(Show::value(e.message())),
        })
}

fn main() -> Result {
    Plugin::new("com.nervedeck.finance", include_str!("../defaults.json"))
        .secret("coingecko_key", "COINGECKO_API_KEY")
        .secret("finnhub_key", "FINNHUB_API_KEY")
        .action("ticker", ticker())
        .action("watchlist-position-dial", watchlist_dial())
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_kit::json;

    #[test]
    fn watchlists() {
        let items = watchlist(&json!({"coins": "BTC, eth,BTC", "stocks": "aapl ^gspc"}));
        assert_eq!(items, vec![Item::Coin("btc".into()), Item::Coin("eth".into()), Item::Stock("AAPL".into()), Item::Stock("^GSPC".into())]);
        assert_eq!(ticker_item(&json!({"market": "stock", "symbol": " voo "})), Item::Stock("VOO".into()));
        assert_eq!(currency(&json!({})), "usd");
    }

    #[test]
    fn tiles() {
        let q = Quote { symbol: "BTC".into(), price: 63491.0, change: Some(-1.69), currency: "USD".into(), points: vec![1.0, 3.0, 2.0], ..Default::default() };
        let v = tile(&q);
        assert_eq!(v.title.as_deref(), Some("BTC ▼1.69%\n$63,491\n▁█▅"));
        assert_eq!(v.image.as_deref(), Some("icons/keys/trending-down"));
    }
}
