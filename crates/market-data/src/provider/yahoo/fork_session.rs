//! Yahoo can report a trade before its daily bar has a close. The chart
//! response already carries both, along with the exchange's session bounds.

use num_traits::ToPrimitive;
use std::ops::RangeBounds;
use yahoo_finance_api::{Quote, YResponse, YahooError};

pub(super) fn daily_quotes(
    response: &YResponse,
    requested: impl RangeBounds<i64>,
    now: i64,
) -> Result<Vec<Quote>, YahooError> {
    let mut bars = response.quotes()?;
    let Some(block) = response.chart.result.as_ref().and_then(|r| r.first()) else {
        return Ok(bars);
    };
    let meta = &block.meta;
    let session = &meta.current_trading_period.regular;
    let (Some(time), Some(price)) = (meta.regular_market_time, meta.regular_market_price) else {
        return Ok(bars);
    };
    let time = i64::from(time);
    let open = i64::from(session.start);

    // Leave completed sessions, historical requests and non-exchange feeds alone.
    if !matches!(meta.instrument_type.as_str(), "EQUITY" | "ETF")
        || !(open..i64::from(session.end)).contains(&now)
        || !(open..=now).contains(&time)
        || !requested.contains(&time)
        || !price.is_finite()
        || price <= 0.0
    {
        return Ok(bars);
    }

    // Yahoo timestamps daily bars at the open or the last trade. Never roll a
    // newer bar back, or carry yesterday's open/range into today's first trade.
    if let Some(bar) = bars.last_mut().filter(|bar| bar.timestamp >= open) {
        if bar.timestamp > time {
            return Ok(bars);
        }
        bar.timestamp = time;
        bar.close = price;
        bar.adjclose = price;
        bar.high = bar.high.max(price);
        bar.low = bar.low.min(price);
    } else {
        bars.push(Quote {
            timestamp: time,
            open: price,
            high: meta.regular_market_day_high.unwrap_or(price).max(price),
            low: meta.regular_market_day_low.unwrap_or(price).min(price),
            close: price,
            adjclose: price,
            volume: meta
                .regular_market_volume
                .and_then(|v| v.to_u64())
                .unwrap_or_default(),
        });
    }
    Ok(bars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const OPEN: i64 = 1_797_517_800;
    const CLOSE: i64 = OPEN + 23_400;

    // Reproduce the chart payload through the real parser: a null close makes
    // quotes() silently omit today's row, even though the trade is present.
    fn chart(close: Option<f64>) -> YResponse {
        let period = |start, end| {
            json!({
                "start": start, "end": end, "timezone": "EST", "gmtoffset": -18000
            })
        };
        YResponse::from_json(json!({"chart": {"result": [{
            "meta": {
                "symbol": "TEST.TO", "instrumentType": "ETF", "currency": "CAD",
                "exchangeName": "TOR", "fullExchangeName": "Toronto",
                "timezone": "EST", "exchangeTimezoneName": "America/Toronto",
                "gmtoffset": -18000, "priceHint": 2, "hasPrePostMarketData": false,
                "dataGranularity": "1d", "range": "",
                "regularMarketTime": OPEN, "regularMarketPrice": 50.45,
                "regularMarketVolume": 588,
                "currentTradingPeriod": {
                    "pre": period(OPEN - 3600, OPEN),
                    "regular": period(OPEN, CLOSE),
                    "post": period(CLOSE, CLOSE + 3600)
                }
            },
            "timestamp": [OPEN - 86400, OPEN],
            "indicators": {"quote": [{
                "open": [49.44, close], "high": [49.97, close], "low": [49.21, close],
                "close": [49.86, close], "volume": [54400, null]
            }]}
        }]}}))
        .unwrap()
    }

    #[test]
    fn opening_trade_fills_null_bar_without_changing_yesterday() {
        let response = chart(None);
        let original = response.quotes().unwrap();
        assert_eq!(original.len(), 1);
        let bars = daily_quotes(&response, OPEN - 86400..=CLOSE, OPEN + 60).unwrap();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0], original[0]);
        assert_eq!(bars[1].timestamp, OPEN);
        assert_eq!(bars[1].close, 50.45);
        assert_eq!(bars[1].volume, 588);
    }

    #[test]
    fn trade_updates_a_live_bar_but_the_close_wins_after_hours() {
        let mut response = chart(Some(50.0));
        let meta = &mut response.chart.result.as_mut().unwrap()[0].meta;
        meta.instrument_type = "EQUITY".into();
        meta.regular_market_time = Some((OPEN + 30) as u32);
        let bars = daily_quotes(&response, .., OPEN + 30).unwrap();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[1].timestamp, OPEN + 30);
        assert_eq!(bars[1].open, 50.0);
        assert_eq!(bars[1].high, 50.45);
        assert_eq!(bars[1].close, 50.45);
        assert_eq!(
            daily_quotes(&response, .., CLOSE).unwrap(),
            response.quotes().unwrap()
        );
    }

    #[test]
    fn newer_bar_and_non_equity_feeds_are_unchanged() {
        let mut response = chart(Some(51.0));
        response.chart.result.as_mut().unwrap()[0].timestamp = Some(vec![OPEN - 86400, OPEN + 30]);
        let original = response.quotes().unwrap();
        assert_eq!(daily_quotes(&response, .., OPEN + 60).unwrap(), original);

        let meta = &mut response.chart.result.as_mut().unwrap()[0].meta;
        meta.instrument_type = "CURRENCY".into();
        meta.regular_market_time = Some((OPEN + 60) as u32);
        assert_eq!(daily_quotes(&response, .., OPEN + 60).unwrap(), original);
    }

    #[test]
    fn ignores_out_of_range_stale_future_and_invalid_trades() {
        let mut response = chart(None);
        let original = response.quotes().unwrap();
        assert_eq!(daily_quotes(&response, ..OPEN, OPEN).unwrap(), original);
        assert_eq!(
            daily_quotes(&response, OPEN + 1.., OPEN + 60).unwrap(),
            original
        );
        for (time, price) in [
            (OPEN - 1, 50.0),
            (OPEN + 1, 50.0),
            (OPEN, 0.0),
            (OPEN, f64::NAN),
        ] {
            let meta = &mut response.chart.result.as_mut().unwrap()[0].meta;
            meta.regular_market_time = Some(time as u32);
            meta.regular_market_price = Some(price);
            assert_eq!(daily_quotes(&response, .., OPEN).unwrap(), original);
        }
    }
}
