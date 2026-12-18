// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Region/environment rate-limit defaults and the US-default policy fallback.
//!
//! The table is maintained in `docs/rate-limits.md`. Production market, order,
//! and query budgets follow the regional provider references; authentication
//! budgets follow the Webull Agent Skills pages where published. Where a value
//! is not published, the US default for that environment is used: HK, JP, and
//! ZA authentication use the US production `10/10s` auth limit, and test
//! environments other than US and EU use the US test defaults
//! (`30/60s` market, order mutation, and order query; `10/10s` auth).
//! [`RateLimitConfig::default`] is the US production default.

use super::RateLimitConfig;
use super::limit::{
    RATE_1_1, RATE_2_2, RATE_10_10, RATE_10_30, RATE_15_1, RATE_30_60, RATE_40_2, RATE_40_10,
    RATE_60_60, RATE_150_10, RATE_300_60, RATE_600_60,
};
use crate::core::endpoints::{Environment, Region};

impl RateLimitConfig {
    /// Returns the documented default rate budgets for one built-in Webull
    /// region/environment deployment.
    ///
    /// The table is maintained in `docs/rate-limits.md`. Its sources are the
    /// [US rate-limit reference](https://developer.webull.com/apis/docs/rate-limits/),
    /// the [EU rate-limit reference](https://developer.webull.eu/apis/docs/rate-limits/),
    /// the regional trade API overviews (for example
    /// [HK](https://developer.webull.hk/apis/docs/trade-api/overview/) and
    /// [AU](https://developer.webull.com.au/apis/docs/trade-api/overview/)),
    /// and the regional Webull Agent Skills pages for authentication where
    /// published.
    ///
    /// Production market, order, and query budgets follow the regional API
    /// references rather than conflicting Agent Skills category summaries. The
    /// US production market-data budget is the minimum published 60/60; the EU
    /// detailed rate-limits reference's 60/60 market-data and 150/10
    /// order-mutation values are used over the EU market-data overview/data API
    /// 300/60 and trade API overview 600/60; HK order mutation uses the safe
    /// market-dependent 1/1s.
    ///
    /// Where a value is unpublished, the US default for that environment is
    /// used:
    ///
    /// - HK, JP, and ZA production (and their test) authentication limits are
    ///   not published on the reviewed provider pages, so they use the US auth
    ///   limit: `10/10s` production, `10/10s` test.
    /// - Test US and test EU values are documented (`30/60s` for market data,
    ///   order mutation, and order query; US auth `10/10s`, EU auth `10/30s`).
    ///   Every other test region uses the US test defaults (`30/60s`, `30/60s`,
    ///   `30/60s`, auth `10/10s`).
    ///
    /// [`Self::default`] is the US production default (market 60/60s, order
    /// mutation 600/60s, order-query 2/2s, authentication 10/10s), intended for
    /// custom or unknown endpoints and as the policy fallback for unpublished
    /// regional values.
    /// The independent streaming HTTP budget follows the AU market-data FAQ
    /// (60/60s production), and conservatively uses the lower US documented
    /// subscription budget (30/60s test, 60/60s production) elsewhere.
    #[must_use]
    pub const fn for_region(region: Region, environment: Environment) -> Self {
        match environment {
            Environment::Production => match region {
                Region::Us => Self::us_production(),
                Region::Hk => Self::new(RATE_600_60, RATE_1_1, RATE_40_2, RATE_10_10)
                    .with_account_list(RATE_60_60)
                    .with_account_balance(RATE_60_60)
                    .with_account_positions(RATE_60_60)
                    .with_order_preview(RATE_40_10),
                Region::Jp | Region::Za => {
                    Self::new(RATE_300_60, RATE_600_60, RATE_2_2, RATE_10_10)
                        .with_instruments(RATE_10_30)
                }
                Region::Sg => Self::new(RATE_300_60, RATE_600_60, RATE_2_2, RATE_10_30)
                    .with_instruments(RATE_10_30),
                Region::Th => Self::new(RATE_300_60, RATE_15_1, RATE_40_2, RATE_10_30)
                    .with_account_balance(RATE_10_30)
                    .with_account_positions(RATE_10_30)
                    .with_order_preview(RATE_15_1),
                Region::Au | Region::My | Region::Uk | Region::Br | Region::Mx => {
                    Self::new(RATE_60_60, RATE_15_1, RATE_40_2, RATE_10_30)
                        .with_account_balance(RATE_10_30)
                        .with_account_positions(RATE_10_30)
                        .with_order_preview(RATE_15_1)
                }
                Region::Eu => Self::new(RATE_60_60, RATE_150_10, RATE_2_2, RATE_10_30)
                    .with_instruments(RATE_10_30),
            },
            Environment::Test => match region {
                Region::Eu => Self::new(RATE_30_60, RATE_30_60, RATE_30_60, RATE_10_30)
                    .with_test_product_rates()
                    .with_account_list(RATE_10_30),
                Region::Us
                | Region::Hk
                | Region::Jp
                | Region::Sg
                | Region::Th
                | Region::Au
                | Region::My
                | Region::Uk
                | Region::Br
                | Region::Mx
                | Region::Za => Self::us_test(),
            },
        }
    }

    /// US production defaults: market 60/60s, order mutation 600/60s, order
    /// query 2/2s, authentication 10/10s.
    const fn us_production() -> Self {
        Self::new(RATE_60_60, RATE_600_60, RATE_2_2, RATE_10_10)
    }

    /// US test defaults: market, order mutation, and order query 30/60s;
    /// authentication 10/10s.
    const fn us_test() -> Self {
        Self::new(RATE_30_60, RATE_30_60, RATE_30_60, RATE_10_10).with_test_product_rates()
    }

    const fn with_test_product_rates(self) -> Self {
        self.with_market_streaming(RATE_30_60)
            .with_instruments(RATE_30_60)
            .with_account_list(RATE_30_60)
            .with_account_balance(RATE_30_60)
            .with_account_positions(RATE_30_60)
            .with_order_preview(RATE_30_60)
    }
}

/// Returns the US production defaults (market 60/60s, order mutation 600/60s,
/// order query 2/2s, authentication 10/10s).
///
/// Built-in deployments use [`RateLimitConfig::for_region`]; custom or unknown
/// endpoints use this default. Unpublished regional/test values also use the
/// US default for that environment.
impl Default for RateLimitConfig {
    fn default() -> Self {
        Self::us_production()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::core::rate::{DEFAULT_MAX_EXIT_RESERVE, RateLimit};

    type Expected = ((usize, u64), (usize, u64), (usize, u64), (usize, u64));

    fn limit(max_requests: usize, seconds: u64) -> RateLimit {
        RateLimit::new(max_requests, Duration::from_secs(seconds))
            .unwrap_or_else(|error| panic!("fixture limit must be valid: {error}"))
    }

    fn assert_limits(config: RateLimitConfig, expected: Expected) {
        let (market, order, query, auth) = expected;
        assert_eq!(config.market_data(), limit(market.0, market.1));
        assert_eq!(config.order_mutation(), limit(order.0, order.1));
        assert_eq!(config.order_query(), limit(query.0, query.1));
        assert_eq!(config.auth(), limit(auth.0, auth.1));
        for kind in crate::RateLimitKind::ALL {
            assert!(config.limit(kind).window() <= super::super::pool::REGIONAL_HISTORY_WINDOW);
        }
        assert_eq!(config.exit_reserve(), 0);
        assert_eq!(config.max_exit_reserve(), DEFAULT_MAX_EXIT_RESERVE);
    }

    #[test]
    fn regional_trading_auxiliary_limits_match_the_published_overviews() {
        use Region::{Au, Br, Eu, Hk, Jp, Mx, My, Sg, Th, Uk, Us, Za};

        // Stock-instrument, account-list, balance, position, and preview
        // limits. HK has no stock instrument listing, so only that value
        // uses the documented US fallback.
        let cases = [
            (Us, (60, 60), (10, 30), (2, 2), (150, 10)),
            (Hk, (60, 60), (60, 60), (60, 60), (40, 10)),
            (Jp, (10, 30), (10, 30), (2, 2), (150, 10)),
            (Sg, (10, 30), (10, 30), (2, 2), (150, 10)),
            (Th, (60, 60), (10, 30), (10, 30), (15, 1)),
            (Au, (60, 60), (10, 30), (10, 30), (15, 1)),
            (My, (60, 60), (10, 30), (10, 30), (15, 1)),
            (Uk, (60, 60), (10, 30), (10, 30), (15, 1)),
            (Br, (60, 60), (10, 30), (10, 30), (15, 1)),
            (Mx, (60, 60), (10, 30), (10, 30), (15, 1)),
            (Za, (10, 30), (10, 30), (2, 2), (150, 10)),
            (Eu, (10, 30), (10, 30), (2, 2), (150, 10)),
        ];
        for (region, instruments, accounts, balance_and_positions, preview) in cases {
            let config = RateLimitConfig::for_region(region, Environment::Production);
            assert_eq!(
                config.instruments(),
                limit(instruments.0, instruments.1),
                "{region}"
            );
            assert_eq!(
                config.account_list(),
                limit(accounts.0, accounts.1),
                "{region}"
            );
            assert_eq!(
                config.account_balance(),
                limit(balance_and_positions.0, balance_and_positions.1),
                "{region}"
            );
            assert_eq!(
                config.account_positions(),
                limit(balance_and_positions.0, balance_and_positions.1),
                "{region}"
            );
            assert_eq!(
                config.order_preview(),
                limit(preview.0, preview.1),
                "{region}"
            );
        }
    }

    #[test]
    fn eu_test_account_list_matches_dedicated_limit() {
        let config = RateLimitConfig::for_region(Region::Eu, Environment::Test);
        assert_eq!(config.account_list(), limit(10, 30));
        assert_eq!(config.instruments(), limit(30, 60));
        assert_eq!(config.account_balance(), limit(30, 60));
        assert_eq!(config.account_positions(), limit(30, 60));
        assert_eq!(config.order_preview(), limit(30, 60));
    }

    #[test]
    fn au_trading_auxiliary_limits_match_the_trade_overview() {
        let production = RateLimitConfig::for_region(Region::Au, Environment::Production);
        assert_eq!(production.instruments(), limit(60, 60));
        assert_eq!(production.account_list(), limit(10, 30));
        assert_eq!(production.account_balance(), limit(10, 30));
        assert_eq!(production.account_positions(), limit(10, 30));
        assert_eq!(production.order_preview(), limit(15, 1));
        let test = RateLimitConfig::for_region(Region::Au, Environment::Test);
        assert_eq!(test.instruments(), limit(30, 60));
        assert_eq!(test.account_list(), limit(30, 60));
        assert_eq!(test.account_balance(), limit(30, 60));
        assert_eq!(test.account_positions(), limit(30, 60));
        assert_eq!(test.order_preview(), limit(30, 60));
    }

    #[test]
    fn for_region_matches_the_documented_table_for_all_24_configs() {
        use Environment::{Production, Test};
        use Region::{Au, Br, Eu, Hk, Jp, Mx, My, Sg, Th, Uk, Us, Za};

        let cases = [
            (Us, Production, ((60, 60), (600, 60), (2, 2), (10, 10))),
            (Hk, Production, ((600, 60), (1, 1), (40, 2), (10, 10))),
            (Jp, Production, ((300, 60), (600, 60), (2, 2), (10, 10))),
            (Sg, Production, ((300, 60), (600, 60), (2, 2), (10, 30))),
            (Th, Production, ((300, 60), (15, 1), (40, 2), (10, 30))),
            (Au, Production, ((60, 60), (15, 1), (40, 2), (10, 30))),
            (My, Production, ((60, 60), (15, 1), (40, 2), (10, 30))),
            (Uk, Production, ((60, 60), (15, 1), (40, 2), (10, 30))),
            (Br, Production, ((60, 60), (15, 1), (40, 2), (10, 30))),
            (Mx, Production, ((60, 60), (15, 1), (40, 2), (10, 30))),
            (Za, Production, ((300, 60), (600, 60), (2, 2), (10, 10))),
            (Eu, Production, ((60, 60), (150, 10), (2, 2), (10, 30))),
            (Us, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (Eu, Test, ((30, 60), (30, 60), (30, 60), (10, 30))),
            (Hk, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (Jp, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (Sg, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (Th, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (Au, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (My, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (Uk, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (Br, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (Mx, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
            (Za, Test, ((30, 60), (30, 60), (30, 60), (10, 10))),
        ];
        assert_eq!(cases.len(), 24);
        for (region, environment, expected) in cases {
            let configuration = RateLimitConfig::for_region(region, environment);
            assert_limits(configuration, expected);
            let streaming_requests = match environment {
                Production => 60,
                Test => 30,
            };
            assert_eq!(
                configuration.market_streaming(),
                limit(streaming_requests, 60)
            );
        }
    }

    #[test]
    fn default_is_the_us_production_default() {
        let default = RateLimitConfig::default();
        assert_limits(default, ((60, 60), (600, 60), (2, 2), (10, 10)));
        assert_eq!(
            default,
            RateLimitConfig::for_region(Region::Us, Environment::Production)
        );
        let us_test = RateLimitConfig::for_region(Region::Us, Environment::Test);
        assert_limits(us_test, ((30, 60), (30, 60), (30, 60), (10, 10)));
        for region in [
            Region::Hk,
            Region::Jp,
            Region::Sg,
            Region::Th,
            Region::Au,
            Region::My,
            Region::Uk,
            Region::Br,
            Region::Mx,
            Region::Za,
        ] {
            assert_eq!(
                RateLimitConfig::for_region(region, Environment::Test),
                us_test,
                "unpublished test regions must use the US test defaults"
            );
        }
    }
}
