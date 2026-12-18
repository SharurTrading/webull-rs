// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Regional variants of the common US stock and ETF market-data contract.

use crate::{Error, Region, ValidationError};

use super::{BarTimespan, FootprintTimespan, HistoricalBarsQuery, StockCategory};

/// Regional differences are limited to the common routes documented in
/// `docs/market-data-http.md`. Custom endpoints without an explicit region
/// keep the original AU contract.
#[derive(Clone, Copy)]
pub(crate) struct StockDataContract(Region);

impl StockDataContract {
    pub(crate) fn for_region(region: Option<Region>) -> Self {
        Self(region.unwrap_or(Region::Au))
    }

    fn unsupported(self, capability: &'static str) -> Error {
        Error::Validation(ValidationError::UnsupportedRegionalCapability {
            region: self.0,
            capability,
        })
    }

    pub(crate) fn validate_category(self, category: StockCategory) -> Result<(), Error> {
        // The EU route-level references list US_STOCK only, even though the
        // market-data overview lists both stocks and ETFs.
        if self.0 == Region::Eu && category == StockCategory::UsEtf {
            return Err(self.unsupported("US_ETF market data"));
        }
        Ok(())
    }

    pub(super) fn requires_tick_session(self) -> bool {
        match self.0 {
            Region::Au | Region::Us | Region::Za => true,
            Region::Hk
            | Region::Jp
            | Region::Sg
            | Region::Th
            | Region::My
            | Region::Uk
            | Region::Br
            | Region::Mx
            | Region::Eu => false,
        }
    }

    pub(super) fn requires_bar_sessions(self) -> bool {
        match self.0 {
            Region::Au | Region::Za => true,
            Region::Us
            | Region::Hk
            | Region::Jp
            | Region::Sg
            | Region::Th
            | Region::My
            | Region::Uk
            | Region::Br
            | Region::Mx
            | Region::Eu => false,
        }
    }

    pub(super) fn requires_quote_order(self) -> bool {
        match self.0 {
            Region::Us | Region::Hk => true,
            Region::Au
            | Region::Jp
            | Region::Sg
            | Region::Th
            | Region::My
            | Region::Uk
            | Region::Br
            | Region::Mx
            | Region::Za
            | Region::Eu => false,
        }
    }

    pub(super) fn validate_footprint_timespan(
        self,
        timespan: FootprintTimespan,
    ) -> Result<(), Error> {
        // JP's explicit route enum differs from its example description, which
        // still lists S5/S15. Use the enumerated values for request admission.
        let supported = if self.0 == Region::Jp {
            matches!(
                timespan,
                FootprintTimespan::M1
                    | FootprintTimespan::M5
                    | FootprintTimespan::M15
                    | FootprintTimespan::M30
                    | FootprintTimespan::M60
                    | FootprintTimespan::M120
                    | FootprintTimespan::M240
                    | FootprintTimespan::D
                    | FootprintTimespan::W
                    | FootprintTimespan::M
                    | FootprintTimespan::Y
            )
        } else {
            matches!(
                timespan,
                FootprintTimespan::S5
                    | FootprintTimespan::S15
                    | FootprintTimespan::M1
                    | FootprintTimespan::M5
                    | FootprintTimespan::M30
            )
        };
        if !supported {
            return Err(self.unsupported("footprint timespan"));
        }
        Ok(())
    }

    pub(super) fn validate_bar_query(self, query: &HistoricalBarsQuery) -> Result<(), Error> {
        self.validate_category(query.category)?;
        if self.0 == Region::Us && matches!(query.timespan, BarTimespan::S5 | BarTimespan::S15) {
            return Err(self.unsupported("historical bar timespan"));
        }
        if (query.start_time.is_some() || query.end_time.is_some())
            && !matches!(self.0, Region::Us | Region::Hk | Region::Jp)
        {
            return Err(self.unsupported("historical bar time bounds"));
        }
        if query.adjust_type.is_some() && !matches!(self.0, Region::Us | Region::Hk) {
            return Err(self.unsupported("historical bar price adjustment"));
        }
        Ok(())
    }
}
