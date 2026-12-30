//! Buy-only projection for a configured target. Never constructs a trade draft.
use super::*;
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) struct CalculatePurchases;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    amount: f64,
    #[serde(alias = "eligibleSymbols")]
    eligible_symbols: Option<Vec<String>>,
    #[serde(default, alias = "allowSells")]
    allow_sells: bool,
}

fn invalid(msg: &str) -> AgentToolError {
    AgentToolError::InvalidInput(msg.into())
}
fn failed(e: impl std::fmt::Display) -> AgentToolError {
    AgentToolError::ExecutionFailed(e.to_string())
}

fn parameters(input: Input, allowed: &str) -> Result<(i64, Vec<String>), AgentToolError> {
    let cents = input.amount * 100.;
    if input.allow_sells
        || !(1.0..=1e10).contains(&cents)
        || (cents.round() - cents).abs() > 0.00001
    {
        return Err(invalid(
            "Buy only. Enter 0.01 to 100000000 with at most two decimals.",
        ));
    }
    let defaults: Vec<_> = allowed
        .split(',')
        .map(|s| s.trim().to_uppercase())
        .collect();
    let mut symbols = input.eligible_symbols.unwrap_or_else(|| defaults.clone());
    if symbols.is_empty() || symbols.len() > 20 {
        return Err(invalid("Select 1 to 20 symbols"));
    }
    for i in 0..symbols.len() {
        symbols[i] = symbols[i].trim().to_uppercase();
        if symbols[i].is_empty()
            || !defaults.contains(&symbols[i])
            || symbols[..i].contains(&symbols[i])
        {
            return Err(invalid(&format!(
                "Choose unique symbols from {}",
                defaults.join(", ")
            )));
        }
    }
    Ok((cents.round() as i64, symbols))
}

// Each pair exchange minimizes the squared residual along one budget-neutral
// direction, constrained to whole cents and nonnegative purchases.
fn solve(cents: i64, funds: &[Vec<f64>], residual: &mut [f64]) -> Result<Vec<i64>, AgentToolError> {
    let mut x = vec![0; funds.len()];
    x[0] = cents;
    for (v, w) in residual.iter_mut().zip(&funds[0]) {
        *v += cents as f64 * w;
    }
    for _ in 0..500 {
        let mut moved = false;
        for (j, a) in funds.iter().enumerate() {
            for (k, b) in funds[..j].iter().enumerate() {
                let mut dot = 0.;
                let mut norm = 0.;
                for ((u, v), e) in a.iter().zip(b).zip(residual.iter()) {
                    dot += (u - v) * e;
                    norm += (u - v) * (u - v);
                }
                if norm < 1e-12 {
                    continue;
                }
                let step = ((-dot / norm).round() as i64).clamp(-x[j], x[k]);
                if step as f64 * (2. * dot + step as f64 * norm) >= -1e-8 {
                    continue;
                }
                x[j] += step;
                x[k] -= step;
                for ((u, v), e) in a.iter().zip(b).zip(residual.iter_mut()) {
                    *e += step as f64 * (u - v);
                }
                moved = true;
            }
        }
        if !moved {
            return Ok(x);
        }
    }
    Err(failed("Purchase calculation did not converge"))
}

#[async_trait::async_trait]
impl AgentTool for CalculatePurchases {
    fn name(&self) -> &'static str {
        "calculate_purchases"
    }
    fn description(&self) -> &'static str {
        "Split new cash across eligible ETFs to reduce squared allocation gaps against the configured target. Amount in portfolio base currency. Fractional buy-only estimates, no sales or orders. Excludes existing cash, taxes, fees and account constraints."
    }
    fn required_scopes(&self) -> &'static [AgentScope] {
        &[AgentScope::HoldingsRead]
    }
    fn access_level(&self) -> AgentToolAccess {
        AgentToolAccess::Read
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","additionalProperties":false,"required":["amount"],"properties":{
            "amount":{"type":"number","minimum":0.01,"maximum":100000000,"description":"New contribution in base currency, up to two decimals"},
            "eligible_symbols":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":20,"description":"Optional subset of configured ETF symbols"},
            "allow_sells":{"type":"boolean","enum":[false],"description":"Only false is supported"}
        }})
    }
    async fn call(
        &self,
        env: Arc<dyn AgentEnvironment>,
        args: Value,
    ) -> Result<AgentToolResult, AgentToolError> {
        let input: Input = serde_json::from_value(args)?;
        let allowed = std::env::var("WF_PURCHASE_SYMBOLS").map_err(failed)?;
        let (cents, symbols) = parameters(input, &allowed)?;
        let id = std::env::var("WF_PURCHASE_TARGET").map_err(failed)?;
        let service = env
            .allocation_target_service()
            .ok_or_else(|| failed("Targets unavailable"))?;
        let target = service
            .get_target(&id)
            .map_err(failed)?
            .filter(|t| t.archived_at.is_none())
            .ok_or_else(|| failed("Check purchase target"))?;
        let drift = env
            .drift_service()
            .ok_or_else(|| failed("Drift unavailable"))?;
        let currency = env.base_currency();
        let report = crate::tools::allocation_drift::drift_report(
            &target,
            env.portfolio_service().as_ref(),
            drift.as_ref(),
            &currency,
            true,
        )
        .await
        .map_err(failed)?;
        let mut categories = BTreeMap::new();
        for row in report.rows {
            if row.target_bps > 0 {
                categories.insert(row.category_id, (row.category_name, row.target_bps, 0.0));
            }
        }
        if categories.values().map(|v| v.1).sum::<i32>() != 10000 {
            return Err(failed("Incomplete target"));
        }
        for row in report.holdings.ok_or_else(|| failed("No holdings"))?.rows {
            if row.is_cash {
                continue;
            }
            if row.is_unknown_category {
                return Err(failed(format!("Missing assignment for {}", row.symbol)));
            }
            categories
                .entry(row.category_id)
                .or_insert((row.category_name, 0, 0.))
                .2 += row
                .value
                .to_f64()
                .ok_or_else(|| failed("Invalid holding value"))?
                * 100.;
        }
        let assets = env.asset_service().get_assets().map_err(failed)?;
        let mut allocations = Vec::new();
        for symbol in &symbols {
            let mut matches = assets
                .iter()
                .filter(|a| a.is_active && a.display_code.as_ref() == Some(symbol));
            let asset = matches
                .next()
                .ok_or_else(|| failed(format!("Missing asset {symbol}")))?;
            if matches.next().is_some() {
                return Err(failed("Ambiguous symbol"));
            }
            let mut weights = BTreeMap::new();
            for item in env
                .taxonomy_service()
                .get_asset_assignments(&asset.id)
                .map_err(failed)?
            {
                if item.taxonomy_id == target.taxonomy_id {
                    categories.entry(item.category_id.clone()).or_insert((
                        item.category_id.clone(),
                        0,
                        0.,
                    ));
                    weights.insert(item.category_id, item.weight);
                }
            }
            if weights.values().sum::<i32>() != 10000 {
                return Err(failed(format!("Incomplete classification for {symbol}")));
            }
            allocations.push(weights);
        }
        let total = categories.values().map(|v| v.2).sum::<f64>();
        if total <= 0. {
            return Err(failed("No invested holdings"));
        }
        let funds: Vec<Vec<f64>> = allocations
            .iter()
            .map(|w| {
                categories
                    .keys()
                    .map(|k| f64::from(*w.get(k).unwrap_or(&0)) / 10000.)
                    .collect()
            })
            .collect();
        let after = total + cents as f64;
        let mut residual: Vec<_> = categories
            .values()
            .map(|(_, bps, v)| v - after * f64::from(*bps) / 10000.)
            .collect();
        let amounts = solve(cents, &funds, &mut residual)?;
        let purchases: Vec<_> = symbols
            .iter()
            .zip(amounts)
            .filter(|(_, a)| *a > 0)
            .map(|(s, a)| json!({"symbol":s,"amount":a as f64/100.}))
            .collect();
        let mut gaps:Vec<_>=categories.values().zip(residual).map(|((name,bps,v),e)|{
        let before=v-total*f64::from(*bps)/10000.;
        (before.abs(),json!({"category":name,"targetPercent":f64::from(*bps)/100.,"gapBefore":before.round()/100.,"gapAfter":e.round()/100.}))
    }).collect();
        gaps.sort_by(|a, b| b.0.total_cmp(&a.0));
        let largest: Vec<_> = gaps.into_iter().take(8).map(|(_, v)| v).collect();
        Ok(AgentToolResult {
            content: json!({"target":target.name,"currency":currency,"amount":cents as f64/100.,"invested":total.round()/100.,"purchases":purchases,"eligibleSymbols":symbols,"largestCurrentGaps":largest,"assumptions":"Estimated fractional purchases. Positive gaps are overweight. Excludes cash balances, fees, tax and account limits. No orders placed."}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn purchase_overlapping_funds() {
        let mut e = [-7000., -3000.];
        assert_eq!(
            solve(10000, &[vec![1., 0.], vec![0.5, 0.5]], &mut e).unwrap(),
            [4000, 6000]
        );
        assert_eq!(e, [0., 0.]);
        assert_eq!(solve(1, &[vec![1., 0.]], &mut e).unwrap(), [1]);
    }
    #[test]
    fn purchase_limits() {
        for bad in [
            json!({"amount":0}),
            json!({"amount":1.001}),
            json!({"amount":1,"allow_sells":true}),
            json!({"amount":1,"eligible_symbols":["B"]}),
            json!({"amount":1,"eligible_symbols":["A","a"]}),
        ] {
            assert!(parameters(serde_json::from_value(bad).unwrap(), "A").is_err());
        }
    }
}
