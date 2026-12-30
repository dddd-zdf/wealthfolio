//! Fork-only: the tools MCP `tools/list` shows, to keep clients' context small.
//!
//! Every listed tool costs each MCP client its name, description and schema in
//! context, so only portfolio checks, spending reads and one-off fixes are listed.
//! The original list came from the server's MCP audit log (2026-09-22 to
//! 2026-10-15) and the owner's scripts. Every other tool stays registered:
//! scripts can call tools by name, and the in-app assistant is unaffected.
//! New upstream tools stay unlisted until added here.

pub const MCP_LISTED_TOOLS: &[&str] = &[
    // Portfolio checks.
    "get_accounts",
    "get_holdings",
    "get_cash_balances",
    "search_activities",
    "get_valuation_history",
    "get_performance",
    "get_net_worth",
    "get_health_status",
    "get_asset_allocation",
    "get_income",
    "calculate_purchases",
    // Spending analysis (read-only).
    "get_spending_report",
    "search_spending_transactions",
    // One-off fixes. The importers call their tools by name, unlisted.
    "mutate_activities",
    "link_transfer_activities",
];

pub fn is_listed_over_mcp(name: &str) -> bool {
    MCP_LISTED_TOOLS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentToolCatalog;

    #[test]
    fn listed_tools_are_registered_in_the_mcp_catalog() {
        let catalog = AgentToolCatalog::mcp_catalog();
        for name in MCP_LISTED_TOOLS {
            assert!(catalog.get(name).is_some(), "{name} is not an MCP tool");
        }
    }
}
