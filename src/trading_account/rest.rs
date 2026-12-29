// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Signed regional trading instrument and account HTTP operations.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Client, DecodeFailure, Environment, Error, RateLimitKind, Region,
    core::wire,
    market_data::{StockCategory, StockSymbol},
};

use super::{
    Account, AccountBalance, AccountBalanceDetails, AccountId, AccountPosition, AccountPositions,
    PositionInstrumentType, StockInstrumentPage, StockInstrumentRequest,
};

const VERSION: &str = "v3";
const INSTRUMENTS: &str = "stock_instruments";
const ACCOUNTS: &str = "account_list";
const BALANCE: &str = "account_balance";
const POSITIONS: &str = "account_positions";

type Query = BTreeMap<String, Vec<String>>;

fn query_pair(query: &mut Query, key: &str, value: impl Into<String>) {
    query.insert(key.to_owned(), vec![value.into()]);
}

fn account_query(account_id: &AccountId) -> Query {
    BTreeMap::from([(
        "account_id".to_owned(),
        vec![account_id.as_str().to_owned()],
    )])
}

fn invalid(operation: &'static str, field: &'static str) -> Error {
    Error::Decode {
        operation,
        failure: DecodeFailure::InvalidField(field),
    }
}

fn required(
    operation: &'static str,
    fields: impl IntoIterator<Item = (&'static str, bool)>,
) -> Result<(), Error> {
    for (field, present) in fields {
        if !present {
            return Err(Error::Decode {
                operation,
                failure: DecodeFailure::MissingField(field),
            });
        }
    }
    Ok(())
}

fn validate_balance(
    operation: &'static str,
    region: Region,
    environment: Option<Environment>,
    balance: &AccountBalanceDetails,
) -> Result<(), Error> {
    let test = environment == Some(Environment::Test);
    if region == Region::Us || (region == Region::Hk && !test) {
        required(
            operation,
            [(
                "total_net_liquidation_value",
                balance.total_net_liquidation_value.is_some(),
            )],
        )?;
    }
    if region == Region::Us {
        required(
            operation,
            [(
                "total_day_profit_loss",
                balance.total_day_profit_loss.is_some(),
            )],
        )?;
    }
    let optional_buying_power = region == Region::Us || (region == Region::Br && test);
    for assets in &balance.account_currency_assets {
        if !optional_buying_power {
            required(operation, [("buying_power", assets.buying_power.is_some())])?;
        }
        if matches!(region, Region::Hk | Region::My) {
            required(
                operation,
                [
                    ("settled_cash", assets.settled_cash.is_some()),
                    ("unsettled_cash", assets.unsettled_cash.is_some()),
                    (
                        "available_withdrawal",
                        assets.available_withdrawal.is_some(),
                    ),
                    ("interests_unpaid", assets.interests_unpaid.is_some()),
                ],
            )?;
        }
    }
    Ok(())
}

fn validate_positions(
    operation: &'static str,
    region: Region,
    positions: &[AccountPosition],
) -> Result<(), Error> {
    for position in positions {
        let bond = position.instrument_type == PositionInstrumentType::Bond;
        if !bond
            && (position.symbol.as_str().contains(' ')
                || position
                    .items
                    .iter()
                    .flatten()
                    .any(|item| item.symbol.as_str().contains(' ')))
        {
            return Err(invalid(operation, "symbol"));
        }
        if region == Region::Jp {
            if bond {
                required(operation, [("position_id", position.position_id.is_some())])?;
            } else {
                required(
                    operation,
                    [
                        ("available_quantity", position.available_quantity.is_some()),
                        ("exchange_code", position.exchange_code.is_some()),
                        ("instrument_id", position.instrument_id.is_some()),
                    ],
                )?;
            }
            required(
                operation,
                [
                    ("market_value", position.market_value.is_some()),
                    ("base_currency", position.base_currency.is_some()),
                    ("fx_rate", position.fx_rate.is_some()),
                    (
                        "base_currency_market_value",
                        position.base_currency_market_value.is_some(),
                    ),
                ],
            )?;
        } else {
            required(operation, [("position_id", position.position_id.is_some())])?;
        }
        if matches!(region, Region::Au | Region::Za)
            && position.instrument_type != PositionInstrumentType::Equity
        {
            return Err(invalid(operation, "instrument_type"));
        }
        // The US and HK option-position schemas require strategy evidence.
        if matches!(region, Region::Us | Region::Hk)
            && position.instrument_type == PositionInstrumentType::Option
        {
            required(
                operation,
                [("option_strategy", position.option_strategy.is_some())],
            )?;
        }
    }
    verify_unique(
        operation,
        "position_id",
        positions
            .iter()
            .filter_map(|position| position.position_id.as_ref()),
    )
}

fn verify_unique<'a, T: Ord + 'a>(
    operation: &'static str,
    field: &'static str,
    values: impl IntoIterator<Item = &'a T>,
) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for value in values {
        if !seen.insert(value) {
            return Err(invalid(operation, field));
        }
    }
    Ok(())
}

fn decode_instruments(
    operation: &'static str,
    body: &[u8],
    request: &StockInstrumentRequest,
) -> Result<StockInstrumentPage, Error> {
    let page: StockInstrumentPage = wire::decode_object(operation, body)?;
    verify_unique(
        operation,
        "instrument_id",
        page.data.iter().map(|instrument| &instrument.instrument_id),
    )?;
    for instrument in &page.data {
        if instrument.category != StockCategory::UsStock {
            return Err(invalid(operation, "category"));
        }
        if request
            .symbols
            .as_ref()
            .is_some_and(|symbols| !symbols.contains(&instrument.symbol))
        {
            return Err(invalid(operation, "symbol"));
        }
        if request
            .status
            .zip(instrument.status)
            .is_some_and(|(expected, returned)| expected != returned)
        {
            return Err(invalid(operation, "status"));
        }
        if request
            .sub_category
            .zip(instrument.sub_category)
            .is_some_and(|(expected, returned)| expected != returned)
        {
            return Err(invalid(operation, "sub_category"));
        }
    }
    Ok(page)
}

impl Client {
    /// Queries a page of US stock instrument profiles through the regional trading API.
    ///
    /// The request selects the documented `US_STOCK` profile category. ETFs
    /// and other listed profile sub-categories are metadata filters; their
    /// presence does not grant trading permissions or assert order coverage.
    /// The returned data and optional opaque continuation key retain source order.
    ///
    /// [AU stock instruments reference](https://developer.webull.com.au/apis/docs/reference/instrument-list/).
    ///
    /// # Errors
    ///
    /// Returns typed authentication, admission, transport, venue, or decode
    /// errors. An unsolicited identity or contradictory explicit response
    /// filter is a decode failure. No additional page is obtained on its own.
    pub async fn stock_instruments(
        &self,
        request: &StockInstrumentRequest,
    ) -> Result<StockInstrumentPage, Error> {
        let mut query = Query::from([(
            "category".to_owned(),
            vec![StockCategory::UsStock.as_str().to_owned()],
        )]);
        if let Some(symbols) = &request.symbols {
            query_pair(
                &mut query,
                "symbols",
                symbols
                    .iter()
                    .map(StockSymbol::as_str)
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        if let Some(sub_category) = request.sub_category {
            query_pair(&mut query, "sub_category", sub_category.as_str());
        }
        if let Some(status) = request.status {
            query_pair(&mut query, "status", status.as_str());
        }
        if let Some(key) = &request.pagination_key {
            query_pair(&mut query, "pagination_key", key.as_str());
        }
        self.trading_get(
            INSTRUMENTS,
            "/trading/instruments/stocks/profiles/list",
            VERSION,
            RateLimitKind::Instruments,
            &query,
            |operation, body| decode_instruments(operation, body, request),
        )
        .await
    }

    /// Lists accounts available through the authenticated application.
    /// Account identities retain exact provider strings, and optional account
    /// classification or type is absent when the provider omits it.
    ///
    /// [AU account list reference](https://developer.webull.com.au/apis/docs/reference/account-list/).
    ///
    /// # Errors
    ///
    /// Returns typed authentication, admission, transport, venue, or decode
    /// failures. Missing or duplicate account identifiers are invalid evidence.
    pub async fn account_list(&self) -> Result<Vec<Account>, Error> {
        self.trading_get(
            ACCOUNTS,
            "/trading/accounts/list",
            VERSION,
            RateLimitKind::AccountList,
            &Query::new(),
            |operation, body| {
                let accounts: Vec<Account> = wire::decode_objects(operation, body)?;
                verify_unique(
                    operation,
                    "account_id",
                    accounts.iter().map(|account| &account.account_id),
                )?;
                Ok(accounts)
            },
        )
        .await
    }

    /// Queries the aggregate and per-currency balances for an exact account ID.
    /// Financial values retain their decimal string precision, and the response
    /// is labeled with the original request identity because the venue does not
    /// echo the account in the response body. On test deployments, Hong Kong
    /// may omit net liquidation and Brazil may omit general buying power.
    ///
    /// [AU account balance reference](https://developer.webull.com.au/apis/docs/reference/account-balance/).
    ///
    /// # Errors
    ///
    /// Returns typed authentication, admission, transport, venue, or decode
    /// errors, including unrepresentable or absent required financial fields.
    pub async fn account_balance(&self, account_id: &AccountId) -> Result<AccountBalance, Error> {
        let region = self.endpoints().region().unwrap_or(Region::Au);
        self.trading_get(
            BALANCE,
            "/trading/assets/balances/get",
            VERSION,
            RateLimitKind::AccountBalance,
            &account_query(account_id),
            |operation, body| {
                let balance: AccountBalanceDetails = wire::decode_object(operation, body)?;
                validate_balance(operation, region, self.endpoints().environment(), &balance)?;
                Ok(AccountBalance {
                    account_id: account_id.clone(),
                    balance,
                })
            },
        )
        .await
    }

    /// Retrieves the current positions for an exact account ID. Returns the
    /// full array in provider order with the validated request identity.
    /// Quantities and prices are retained precisely; no position side or cost
    /// calculation is inferred by this provider-native client.
    ///
    /// [AU account positions reference](https://developer.webull.com.au/apis/docs/reference/account-position/).
    ///
    /// # Errors
    ///
    /// Returns typed authentication, admission, transport, venue, or decode
    /// errors. Missing or duplicate positions and invalid exact financial
    /// values cannot produce successful results.
    pub async fn account_positions(
        &self,
        account_id: &AccountId,
    ) -> Result<AccountPositions, Error> {
        let region = self.endpoints().region().unwrap_or(Region::Au);
        self.trading_get(
            POSITIONS,
            "/trading/assets/positions/list",
            VERSION,
            RateLimitKind::AccountPositions,
            &account_query(account_id),
            |operation, body| {
                let positions: Vec<AccountPosition> = wire::decode_objects(operation, body)?;
                validate_positions(operation, region, &positions)?;
                Ok(AccountPositions {
                    account_id: account_id.clone(),
                    positions,
                })
            },
        )
        .await
    }
}
