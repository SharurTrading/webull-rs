// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Regional trading instrument and account HTTP contracts using loopback fixtures.

use httpmock::prelude::*;
use serde_json::json;
use std::time::Duration;

use webull_client::{
    Client, Credentials, Decimal, DecodeFailure, Endpoints, Environment, Error, RateLimit,
    RateLimitConfig, RateLimitKind, RateLimiter, Region,
    market_data::{StockCategory, StockSymbol},
    trading_account::{
        AccountBalanceDetails, AccountClass, AccountId, AccountPosition, AccountRequestError,
        AccountType, InstrumentPaginationKey, InstrumentStatus, InstrumentSubCategory, PositionId,
        PositionInstrumentType, StockInstrumentRequest,
    },
};

async fn fixture_client(server: &MockServer) -> Client {
    fixture_client_for_deployment(server, None).await
}

async fn fixture_client_for_deployment(
    server: &MockServer,
    deployment: Option<(Region, Environment)>,
) -> Client {
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled":false}));
        })
        .await;
    let client = Client::builder(
        Credentials::new("fixture-app-key", "fixture-app-secret").expect("fixture credentials"),
        deployment
            .map_or_else(
                || Endpoints::custom(&server.base_url()),
                |(region, environment)| {
                    Endpoints::custom_for_region(region, environment, &server.base_url())
                },
            )
            .expect("fixture endpoints"),
    )
    .build()
    .expect("fixture client");
    client.authenticate().await.expect("fixture authentication");
    config.assert_async().await;
    client
}

fn account() -> AccountId {
    AccountId::new("0001234567890123456789").expect("fixture account ID")
}

fn decimal(value: &str) -> Decimal {
    Decimal::from_str_exact(value).expect("fixture exact decimal")
}

fn instrument(symbol: &str, id: &str) -> serde_json::Value {
    json!({
        "name":"Example stock", "instrument_id":id, "exchange_code":"NSQ",
        "category":"US_STOCK", "symbol":symbol, "status":"OC",
        "shortable":false, "fractionable":true, "marginable":true,
        "overnight_trading_supported":false, "margin_requirement_long":"0.500000000001",
        "margin_requirement_short":"0.55", "intraday_margin_long":"0.3",
        "intraday_margin_short":"0.4", "maintenance_margin_long":"0.65",
        "maintenance_margin_short":"0.7", "easy_to_borrow":false,
        "lot_size":"1", "currency":"USD", "sub_category":"COMMON_STOCK"
    })
}

async fn read_positions(
    region: Region,
    rows: serde_json::Value,
) -> Result<webull_client::trading_account::AccountPositions, Error> {
    let server = MockServer::start_async().await;
    let client = fixture_client_for_deployment(&server, Some((region, Environment::Test))).await;
    let positions = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/assets/positions/list")
                .header("x-version", "v3")
                .header_exists("x-signature")
                .query_param("account_id", account().as_str());
            then.json_body(rows);
        })
        .await;
    let result = client.account_positions(&account()).await;
    positions.assert_async().await;
    result
}

fn jp_equity() -> serde_json::Value {
    json!({
        "currency":"USD","symbol":"ZZZA","instrument_type":"EQUITY",
        "quantity":"14.0000000000","available_quantity":"0E-10","cost_price":"1.46",
        "last_price":"1.46","market_value":"20.44","unrealized_profit_loss":"0.00",
        "base_currency":"JPY","base_currency_market_value":"3267.00","fx_rate":"159.83",
        "exchange_code":"NYSE","instrument_id":"fixture-equity","account_tax_type":"GENERAL"
    })
}

fn jp_bond() -> serde_json::Value {
    json!({
        "currency":"USD","symbol":"SIM   BOND01","instrument_type":"BOND",
        "position_id":"fixture-bond","quantity":"123.0000000000","cost_price":"124.71",
        "last_price":"72.90","market_value":"89.67","unrealized_profit_loss":"-63.72",
        "base_currency":"JPY","base_currency_market_value":"14334.00","fx_rate":"159.85000",
        "items":[{
            "item_id":"fixture-item","instrument_id":"1234","symbol":"SIM   BOND01",
            "symbol_name":"Example bond","exchange_code":"BOND","side":"BUY",
            "quantity":"123.0000000000","available_quantity":"123","account_tax_type":"GENERAL",
            "cost_price":"124.71","market_value":"89.67","option_exercise_price":"0E-10",
            "option_contract_multiplier":"0.0100000000","option_contract_deliverable":"0.0100000000"
        }]
    })
}

#[tokio::test]
async fn jp_available_quantity_preserves_exact_scientific_text() {
    let zero = jp_equity();
    let mut small = jp_equity();
    small["instrument_id"] = json!("another-equity");
    small["available_quantity"] = json!("1.25e-6");
    let result = read_positions(Region::Jp, json!([zero, small]))
        .await
        .expect("JP equity positions");
    let [zero, small] = result.positions.as_slice() else {
        panic!("expected two positions");
    };
    assert_eq!(zero.available_quantity, Some(Decimal::ZERO));
    assert_eq!(zero.quantity, decimal("14"));
    assert_eq!(small.available_quantity, Some(decimal("0.00000125")));
}

#[tokio::test]
async fn jp_mixed_bond_and_equity_positions_keep_distinct_identities() {
    let mut equity = jp_equity();
    equity["available_quantity"] = json!("14");
    let result = read_positions(Region::Jp, json!([equity, jp_bond()]))
        .await
        .expect("JP mixed inventory");
    let [equity, bond] = result.positions.as_slice() else {
        panic!("expected both positions");
    };
    assert_eq!(equity.available_quantity, Some(decimal("14")));
    assert!(equity.position_id.is_none());
    assert_eq!(
        bond.position_id.as_ref().map(PositionId::as_str),
        Some("fixture-bond")
    );
    assert_eq!(bond.quantity, decimal("123"));
    assert_eq!(bond.instrument_type, PositionInstrumentType::Bond);
    assert_eq!(bond.symbol.as_str(), "SIM   BOND01");
    assert_eq!(bond.market_value, Some(decimal("89.67")));
    assert_eq!(bond.base_currency_market_value, Some(decimal("14334")));
    assert_eq!(bond.unrealized_profit_loss, decimal("-63.72"));
    assert_eq!(bond.instrument_id, None);
    assert_eq!(bond.available_quantity, None);
    assert_eq!(bond.exchange_code, None);
    let Some([item]) = bond.items.as_deref() else {
        panic!("expected the item inside its bond position");
    };
    assert_eq!(item.item_id.as_str(), "fixture-item");
    assert_eq!(item.instrument_id.as_str(), "1234");
    assert_eq!(item.symbol.as_str(), "SIM   BOND01");
    assert_eq!(item.available_quantity, decimal("123"));
    assert_eq!(item.option_exercise_price, Some(Decimal::ZERO));
    assert_eq!(item.option_contract_multiplier, Some(decimal("0.01")));
}

#[tokio::test]
async fn jp_positions_keep_product_specific_validation() {
    for field in ["exchange_code", "instrument_id", "available_quantity"] {
        let mut row = jp_equity();
        row["available_quantity"] = json!("14");
        row[field] = json!(null);
        assert!(matches!(
            read_positions(Region::Jp, json!([row])).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
    }
    let mut equity = jp_equity();
    equity["symbol"] = json!("SIM   BOND01");
    let mut bond = jp_bond();
    bond["position_id"] = json!(null);
    let mut malformed = jp_bond();
    malformed["items"][0]["quantity"] = json!(123);
    let mut whitespace = jp_bond();
    whitespace["symbol"] = json!("SIM\tBOND");
    for row in [equity, bond, malformed, whitespace] {
        assert!(matches!(
            read_positions(Region::Jp, json!([row])).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
    }
    assert!(StockSymbol::new("SIM   BOND01").is_err());
    assert!(matches!(
        read_positions(Region::Jp, json!([jp_bond(), jp_bond()])).await,
        Err(Error::HttpDecode { status: 200, .. })
    ));
}

#[tokio::test]
async fn passive_bond_rows_obey_the_existing_regional_position_contract() {
    let mut row = jp_bond();
    row.as_object_mut().expect("holding").remove("fx_rate");
    for region in [
        Region::Us,
        Region::Hk,
        Region::Sg,
        Region::Th,
        Region::My,
        Region::Uk,
        Region::Br,
        Region::Mx,
        Region::Eu,
    ] {
        let positions = read_positions(region, json!([row]))
            .await
            .expect("passive bond position");
        assert_eq!(
            positions.positions[0].instrument_type,
            PositionInstrumentType::Bond
        );
    }
    for region in [Region::Jp, Region::Au, Region::Za] {
        assert!(matches!(
            read_positions(region, json!([row])).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
    }
}

#[test]
fn jp_available_quantity_rejects_inexact_and_unquoted_values() {
    for invalid in [
        json!(0),
        json!(1.25e-6),
        json!("1E-29"),
        json!("1e99"),
        json!("3E"),
    ] {
        let mut row = jp_equity();
        row["available_quantity"] = invalid;
        assert!(serde_json::from_value::<AccountPosition>(row).is_err());
    }
}

#[test]
fn optional_position_costs_require_exact_decimal_text() {
    for field in ["total_cost", "cost_price_with_fees"] {
        for invalid in [
            json!(12),
            json!("bad"),
            json!("0.00000000000000000000000000001"),
        ] {
            let row = json!({
                "position_id":"fixture-1","currency":"USD","symbol":"AAPL","instrument_type":"EQUITY",
                "quantity":"1","last_price":"337.59","cost_price":"343.57","unrealized_profit_loss":"-5.98",
                (field):invalid
            });
            assert!(
                serde_json::from_value::<AccountPosition>(row).is_err(),
                "{field}: {invalid}"
            );
        }
    }
}

#[tokio::test]
async fn au_positions_preserve_independently_reported_costs() {
    let server = MockServer::start_async().await;
    let client =
        fixture_client_for_deployment(&server, Some((Region::Au, Environment::Test))).await;
    let positions = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/assets/positions/list")
                .header("x-version", "v3")
                .header_exists("x-signature")
                .query_param("account_id", account().as_str());
            then.json_body(json!([
                {
                    "position_id":"fixture-1","currency":"USD","symbol":"AAPL","instrument_type":"EQUITY",
                    "quantity":"1.0000000000","cost_price":"343.57","cost_price_with_fees":"343.57",
                    "total_cost":"343.57","last_price":"337.59","unrealized_profit_loss":"-5.98"
                },
                {
                    "position_id":"fixture-2","currency":"USD","symbol":"ZZZA","instrument_type":"EQUITY",
                    "quantity":"2","cost_price":"10","cost_price_with_fees":"10.000000000000000003",
                    "last_price":"11","unrealized_profit_loss":"2"
                },
                {
                    "position_id":"fixture-3","currency":"USD","symbol":"ZZZB","instrument_type":"EQUITY",
                    "quantity":"3","cost_price":"10","total_cost":"30.000000000000000009",
                    "last_price":"11","unrealized_profit_loss":"3"
                }
            ]));
        })
        .await;
    let result = client
        .account_positions(&account())
        .await
        .expect("AU positions");
    positions.assert_async().await;
    let [both, with_fees, total] = result.positions.as_slice() else {
        panic!("expected three positions");
    };
    assert_eq!(both.total_cost, Some(decimal("343.57")));
    assert_eq!(both.cost_price_with_fees, Some(decimal("343.57")));
    assert_eq!(with_fees.cost_price, decimal("10"));
    assert_eq!(
        with_fees.cost_price_with_fees,
        Some(decimal("10.000000000000000003"))
    );
    assert_eq!(with_fees.total_cost, None);
    assert_eq!(total.total_cost, Some(decimal("30.000000000000000009")));
    assert_eq!(total.cost_price_with_fees, None);
}

#[test]
fn documented_regional_account_classification_and_optional_position_identity_decode() {
    let account = serde_json::from_value::<webull_client::trading_account::Account>(json!({
        "account_id":"fixture-us-account",
        "account_type":"MARGIN",
        "account_class":"INDIVIDUAL_MARGIN",
        "account_label":"Individual Margin"
    }))
    .expect("documented US account class");
    assert_eq!(account.account_id.as_str(), "fixture-us-account");
    assert_eq!(account.account_class, Some(AccountClass::IndividualMargin));
    let position = serde_json::from_value::<AccountPosition>(json!({
        "currency":"JPY","quantity":"1","symbol":"AAPL","instrument_type":"EQUITY",
        "last_price":"120.0","cost_price":"121.0","unrealized_profit_loss":"-1",
        "available_quantity":"1","market_value":"120","exchange_code":"NSQ",
        "instrument_id":"913256135","base_currency":"JPY","fx_rate":"1",
        "base_currency_market_value":"120","account_tax_type":"GENERAL"
    }))
    .expect("documented JP position without position_id");
    assert_eq!(position.quantity, decimal("1"));
    assert_eq!(position.total_cost, None);
    assert_eq!(position.cost_price_with_fees, None);
    assert!(position.position_id.is_none());
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "all regional account routes are exercised in the same schema fixture matrix"
)]
async fn regional_account_routes_retain_documented_fields_and_us_instrument_filter() {
    for (region, account_type, account_class, currency) in [
        (Region::Au, "CASH", "INDIVIDUAL_CASH", "USD"),
        (Region::Us, "MARGIN", "INDIVIDUAL_MARGIN", "USD"),
        (Region::Hk, "MARGIN", "INDIVIDUAL_MRGN", "HKD"),
        (Region::Jp, "US_MARGIN", "INDIVIDUAL_US_MARGIN", "JPY"),
        (Region::Sg, "MARGIN", "INDIVIDUAL_MRGN", "USD"),
        (Region::Th, "CASH", "INDIVIDUAL_CASH", "THB"),
        (Region::My, "CASH", "INDIVIDUAL_CASH", "USD"),
        (Region::Uk, "CASH", "STOCK_ISA_CASH", "GBP"),
        (Region::Br, "CASH", "INDIVIDUAL_CASH", "USD"),
        (Region::Mx, "CASH", "INDIVIDUAL_CASH", "USD"),
        (Region::Za, "CASH", "INDIVIDUAL_CASH", "USD"),
        (Region::Eu, "US_MARGIN", "INDIVIDUAL_US_OPTION", "EUR"),
    ] {
        let server = MockServer::start_async().await;
        let client =
            fixture_client_for_deployment(&server, Some((region, Environment::Production))).await;
        let list = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/accounts/list")
                    .header("x-version", "v3");
                then.json_body(json!([{
                    "account_id":"fixture-account",
                    "account_type":account_type,
                    "account_class":account_class,
                }]));
            })
            .await;
        let mut assets = json!({
            "currency":currency,"cash_balance":"1.25","market_value":"10","unrealized_profit_loss":"-0.25",
        });
        if region != Region::Us {
            assets["buying_power"] = json!("5");
        }
        if matches!(region, Region::Hk | Region::My) {
            assets["settled_cash"] = json!("1.25");
            assets["unsettled_cash"] = json!("0");
            assets["available_withdrawal"] = json!("3.0558743194E8");
            assets["interests_unpaid"] = json!("0");
        }
        let mut balance = json!({
            "total_asset_currency":currency,"total_cash_balance":"1.25",
            "total_market_value":"10","total_unrealized_profit_loss":"-0.25",
            "account_currency_assets":[assets],
        });
        if matches!(region, Region::Us | Region::Hk) {
            balance["total_net_liquidation_value"] = json!("11.25");
        }
        if region == Region::Us {
            balance["total_day_profit_loss"] = json!("0.25");
        }
        let balances = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/assets/balances/get")
                    .query_param("account_id", account().as_str());
                then.json_body(balance.clone());
            })
            .await;
        let mut position = json!({
            "position_id":"fixture-position",
            "symbol":"AAPL","currency":currency,"instrument_type":"EQUITY",
            "quantity":"0.25","last_price":"100","cost_price":"101","unrealized_profit_loss":"-0.25",
        });
        if region == Region::Jp {
            position
                .as_object_mut()
                .expect("fixture object")
                .remove("position_id");
            position["instrument_id"] = json!("fixture-instrument");
            position["exchange_code"] = json!("NASDAQ");
            position["available_quantity"] = json!("0.25");
            position["market_value"] = json!("25");
            position["base_currency"] = json!("JPY");
            position["fx_rate"] = json!("145");
            position["base_currency_market_value"] = json!("3625");
            position["account_tax_type"] = json!("GENERAL");
        }
        let positions = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/assets/positions/list")
                    .query_param("account_id", account().as_str());
                then.json_body(json!([position]));
            })
            .await;
        let profiles = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/instruments/stocks/profiles/list")
                    .query_param("category", "US_STOCK");
                then.json_body(json!({"data":[instrument("AAPL","fixture-instrument")]}));
            })
            .await;
        assert_eq!(
            client.account_list().await.expect("regional account list")[0]
                .account_id
                .as_str(),
            "fixture-account"
        );
        let balance = client
            .account_balance(&account())
            .await
            .expect("regional balance");
        assert_eq!(balance.balance.total_asset_currency.as_str(), currency);
        assert_eq!(
            balance.balance.account_currency_assets[0].buying_power,
            (region != Region::Us).then(|| decimal("5"))
        );
        assert_eq!(
            balance.balance.account_currency_assets[0].available_withdrawal,
            matches!(region, Region::Hk | Region::My).then(|| decimal("305587431.94"))
        );
        let positions_result = client
            .account_positions(&account())
            .await
            .expect("regional positions");
        assert_eq!(
            positions_result.positions[0].position_id.is_some(),
            region != Region::Jp
        );
        assert_eq!(positions_result.positions[0].quantity, decimal("0.25"));
        if region == Region::Jp {
            assert_eq!(positions_result.positions[0].fx_rate, Some(decimal("145")));
        }
        let request = StockInstrumentRequest::builder()
            .build()
            .expect("fixture request");
        assert_eq!(
            client
                .stock_instruments(&request)
                .await
                .expect("regional instruments")
                .data[0]
                .category,
            StockCategory::UsStock
        );
        for mock in [list, balances, positions, profiles] {
            mock.assert_async().await;
        }
    }
}

#[tokio::test]
async fn instrument_symbol_query_preserves_order_precision_and_cursor() {
    let server = MockServer::start_async().await;
    let client = fixture_client(&server).await;
    let page_key = InstrumentPaginationKey::new("synthetic+/page==").expect("fixture key");
    let mock=server.mock_async(|when,then|{
        when.method(GET).path("/trading/instruments/stocks/profiles/list")
            .header("x-version","v3").header("x-signature-algorithm","HMAC-SHA256")
            .query_param("category","US_STOCK").query_param("symbols","ZZZA,ZZZB")
            .query_param("status","OC").query_param("pagination_key",page_key.as_str())
            .query_param_missing("sub_category");
        then.status(200).json_body(json!({"data":[instrument("ZZZB","0002"), instrument("ZZZA","0001")], "pagination_key":"next+/page=="}));
    }).await;
    let symbols = [
        StockSymbol::new("ZZZA").expect("fixture symbol"),
        StockSymbol::new("ZZZB").expect("fixture symbol"),
    ];
    let request = StockInstrumentRequest::builder()
        .symbols(&symbols)
        .status(InstrumentStatus::Tradable)
        .pagination_key(&page_key)
        .build()
        .expect("fixture request");
    let page = client
        .stock_instruments(&request)
        .await
        .expect("fixture page");
    assert_eq!(page.data.len(), 2);
    let row = &page.data[0];
    assert_eq!(row.instrument_id.as_str(), "0002");
    assert_eq!(row.symbol.as_str(), "ZZZB");
    assert_eq!(row.category, StockCategory::UsStock);
    assert_eq!(row.margin_requirement_long, Some(decimal("0.500000000001")));
    assert_eq!(row.maintenance_margin_short, Some(decimal("0.7")));
    assert_eq!(row.overnight_trading_supported, Some(false));
    assert_eq!(
        page.pagination_key
            .as_ref()
            .map(InstrumentPaginationKey::as_str),
        Some("next+/page==")
    );
    mock.assert_async().await;
}

#[tokio::test]
async fn instrument_directory_filter_does_not_invent_symbols_or_next_page() {
    let server = MockServer::start_async().await;
    let client = fixture_client(&server).await;
    let mock=server.mock_async(|when,then|{
        when.method(GET).path("/trading/instruments/stocks/profiles/list")
            .query_param("category","US_STOCK").query_param("sub_category","ETF")
            .query_param_missing("symbols").query_param_missing("pagination_key");
        then.status(200).json_body(json!({"data":[{"instrument_id":"0003","symbol":"ZZZC","category":"US_STOCK","sub_category":"ETF"}]}));
    }).await;
    let request = StockInstrumentRequest::builder()
        .sub_category(InstrumentSubCategory::Etf)
        .build()
        .expect("fixture directory");
    let page = client
        .stock_instruments(&request)
        .await
        .expect("fixture page");
    assert!(page.pagination_key.is_none());
    assert_eq!(page.data[0].sub_category, Some(InstrumentSubCategory::Etf));
    assert_eq!(page.data[0].status, None);
    mock.assert_async().await;
}

#[tokio::test]
async fn regional_test_accounts_preserve_mrgn_and_the_reported_class() {
    for (region, class, expected) in [
        (Region::Au, "INDIVIDUAL_MRGN", AccountClass::IndividualMrgn),
        (Region::Sg, "INDIVIDUAL_MRGN", AccountClass::IndividualMrgn),
        (
            Region::Hk,
            "INSTITUTIONAL_MRGN",
            AccountClass::InstitutionalMrgn,
        ),
    ] {
        let server = MockServer::start_async().await;
        let client =
            fixture_client_for_deployment(&server, Some((region, Environment::Test))).await;
        let list = server
            .mock_async(|when, then| {
                when.method(GET).path("/trading/accounts/list");
                then.status(200).json_body(json!([{
                    "account_class":class,
                    "account_id":"fixture-account",
                    "account_number":"SYNTH-001",
                    "account_type":"MRGN",
                    "user_id":"00042"
                }]));
            })
            .await;
        let rows = client.account_list().await.expect("test account list");
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.account_id.as_str(), "fixture-account");
        assert_eq!(row.account_type, Some(AccountType::Mrgn));
        assert_eq!(row.account_class, Some(expected));
        list.assert_async().await;
    }
}

async fn read_balance(
    region: Region,
    environment: Environment,
    body: &serde_json::Value,
) -> Result<AccountBalanceDetails, Error> {
    let server = MockServer::start_async().await;
    let client = fixture_client_for_deployment(&server, Some((region, environment))).await;
    let mock = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/assets/balances/get")
                .query_param("account_id", account().as_str());
            then.status(200).json_body_obj(body);
        })
        .await;
    let result = client.account_balance(&account()).await;
    mock.assert_async().await;
    result.map(|response| response.balance)
}

fn hk_test_balance() -> serde_json::Value {
    json!({
        "total_asset_currency":"HKD","total_cash_balance":"-68859.77",
        "total_market_value":"0.00","total_unrealized_profit_loss":"0.00","init_margin":"0.00",
        "account_currency_assets":[{
            "currency":"USD","cash_balance":"-8817.68","market_value":"0.00",
            "unrealized_profit_loss":"0.00","buying_power":"0.00",
            "settled_cash":"-8817.68","unsettled_cash":"0.00","interests_unpaid":"-32.58",
            "available_withdrawal":"0.00","held_amount":"0.00","frozen_amount":"32.58","init_margin":"0.00"
        }]
    })
}

fn br_test_balance() -> serde_json::Value {
    json!({
        "total_asset_currency":"USD","total_cash_balance":"2000030.49",
        "total_market_value":"47.67","total_unrealized_profit_loss":"-1.64",
        "total_net_liquidation_value":"2000078.16","total_day_profit_loss":"0.00",
        "maintenance_margin":"18.57","open_margin_calls":[],
        "account_currency_assets":[{
            "currency":"USD","cash_balance":"2000030.49","market_value":"47.67",
            "unrealized_profit_loss":"-1.64","net_liquidation_value":"2000078.16",
            "day_profit_loss":"0.00","option_buying_power":"2000047.68",
            "day_buying_power":"8000238.38","overnight_buying_power":"4000095.35",
            "night_trading_buying_power":"2000030.49"
        }]
    })
}

#[tokio::test]
async fn hk_test_balance_keeps_cash_without_net_liquidation() {
    let balance = read_balance(Region::Hk, Environment::Test, &hk_test_balance())
        .await
        .expect("HK test balance");
    assert_eq!(balance.total_net_liquidation_value, None);
    assert_eq!(balance.total_asset_currency.as_str(), "HKD");
    assert_eq!(balance.total_cash_balance, decimal("-68859.77"));
    let usd = &balance.account_currency_assets[0];
    assert_eq!(usd.currency.as_str(), "USD");
    assert_eq!(usd.cash_balance, decimal("-8817.68"));
    assert_eq!(usd.interests_unpaid, Some(decimal("-32.58")));
    assert_eq!(usd.buying_power, Some(Decimal::ZERO));
}

#[tokio::test]
async fn br_test_balance_keeps_distinct_session_buying_power_without_a_general_value() {
    let balance = read_balance(Region::Br, Environment::Test, &br_test_balance())
        .await
        .expect("BR test balance");
    assert_eq!(
        balance.total_net_liquidation_value,
        Some(decimal("2000078.16"))
    );
    let assets = &balance.account_currency_assets[0];
    assert_eq!(assets.buying_power, None);
    assert_eq!(assets.day_buying_power, Some(decimal("8000238.38")));
    assert_eq!(assets.overnight_buying_power, Some(decimal("4000095.35")));
    assert_eq!(
        assets.night_trading_buying_power,
        Some(decimal("2000030.49"))
    );
}

#[tokio::test]
async fn production_balances_require_the_regional_fields_omitted_by_test_accounts() {
    for (region, body, missing) in [
        (Region::Hk, hk_test_balance(), "total_net_liquidation_value"),
        (Region::Br, br_test_balance(), "buying_power"),
    ] {
        assert!(matches!(
            read_balance(region, Environment::Production, &body).await,
            Err(Error::HttpDecode { status: 200, source, .. }) if matches!(
                *source, Error::Decode { failure: DecodeFailure::MissingField(field), .. } if field == missing
            )
        ));
    }
}

#[tokio::test]
async fn account_routes_preserve_account_metadata_exact_balances_and_positions() {
    let server = MockServer::start_async().await;
    let client = fixture_client(&server).await;
    let requested = account();
    let list=server.mock_async(|when,then|{
        when.method(GET).path("/trading/accounts/list").header("x-version","v3");
        then.status(200).json_body(json!([{"user_id":"00042","account_id":requested.as_str(),"account_number":"SYNTH-001","account_type":"CASH","account_class":"INDIVIDUAL_CASH"}]));
    }).await;
    let balance=server.mock_async(|when,then|{
        when.method(GET).path("/trading/assets/balances/get").header("x-version","v3").query_param("account_id",requested.as_str());
        then.status(200).json_body(json!({
            "total_asset_currency":"USD", "total_cash_balance":"9007199254740993.123456789",
            "total_market_value":"10.5", "total_unrealized_profit_loss":"-1.005",
            "account_currency_assets":[{"currency":"USD","cash_balance":"11.005","market_value":"10.5","buying_power":"22.05","unrealized_profit_loss":"-1.005"}]
        }));
    }).await;
    let positions=server.mock_async(|when,then|{
        when.method(GET).path("/trading/assets/positions/list").header("x-version","v3").query_param("account_id",requested.as_str());
        then.status(200).json_body(json!([{"position_id":"position-0001","currency":"USD","quantity":"0.125000000001","symbol":"ZZZA","instrument_type":"EQUITY","last_price":"123.000000000012","cost_price":"124","unrealized_profit_loss":"-0.125"}]));
    }).await;
    let accounts = client.account_list().await.expect("fixture account list");
    let row = &accounts[0];
    assert_eq!(row.account_id, requested);
    assert_eq!(
        row.user_id
            .as_ref()
            .map(webull_client::trading_account::UserId::as_str),
        Some("00042")
    );
    assert_eq!(
        row.account_number
            .as_ref()
            .map(webull_client::trading_account::AccountNumber::as_str),
        Some("SYNTH-001")
    );
    assert_eq!(row.account_type, Some(AccountType::Cash));
    assert_eq!(row.account_class, Some(AccountClass::IndividualCash));
    let result = client
        .account_balance(&requested)
        .await
        .expect("fixture account balance");
    assert_eq!(result.account_id, requested);
    assert_eq!(result.balance.total_asset_currency.as_str(), "USD");
    assert_eq!(
        result.balance.total_cash_balance,
        decimal("9007199254740993.123456789")
    );
    assert_eq!(
        result.balance.account_currency_assets[0].buying_power,
        Some(decimal("22.05"))
    );
    let result = client
        .account_positions(&requested)
        .await
        .expect("fixture positions");
    assert_eq!(result.account_id, requested);
    assert_eq!(
        result.positions[0]
            .position_id
            .as_ref()
            .map(webull_client::trading_account::PositionId::as_str),
        Some("position-0001")
    );
    assert_eq!(result.positions[0].quantity, decimal("0.125000000001"));
    assert_eq!(result.positions[0].last_price, decimal("123.000000000012"));
    assert_eq!(
        result.positions[0].unrealized_profit_loss,
        decimal("-0.125")
    );
    list.assert_async().await;
    balance.assert_async().await;
    positions.assert_async().await;
}

#[test]
fn request_validation_refuses_ineffective_filters_and_unusable_identities() {
    assert!(AccountId::new("").is_err());
    assert!(AccountId::new("id with whitespace").is_err());
    assert!(InstrumentPaginationKey::new("").is_err());
    assert!(serde_json::from_str::<AccountId>("123").is_err());
    assert!(serde_json::from_str::<AccountId>(r#"""#).is_err());
    assert_eq!(
        serde_json::to_value(account()).expect("identity serialization"),
        json!(account().as_str())
    );
    let symbol = StockSymbol::new("ZZZA").expect("fixture symbol");
    assert!(matches!(
        StockInstrumentRequest::builder()
            .symbols(&[symbol.clone(), symbol.clone()])
            .build(),
        Err(AccountRequestError::DuplicateSymbol)
    ));
    assert!(matches!(
        StockInstrumentRequest::builder().symbols(&[]).build(),
        Err(AccountRequestError::SymbolCount)
    ));
    assert!(matches!(
        StockInstrumentRequest::builder()
            .symbols(&[symbol])
            .sub_category(InstrumentSubCategory::Etf)
            .build(),
        Err(AccountRequestError::ConflictingInstrumentFilters)
    ));
    let too_many = (0..101)
        .map(|index| StockSymbol::new(format!("SYM{index}")).expect("fixture symbol"))
        .collect::<Vec<_>>();
    assert!(matches!(
        StockInstrumentRequest::builder().symbols(&too_many).build(),
        Err(AccountRequestError::SymbolCount)
    ));
}

#[tokio::test]
async fn account_routes_require_authority_and_charge_documented_route_budgets() {
    let server = MockServer::start_async().await;
    let limit = RateLimit::new(1, Duration::from_secs(60)).expect("fixture rate limit");
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_instruments(limit)
            .with_account_list(limit)
            .with_account_balance(limit)
            .with_account_positions(limit),
    );
    let client = Client::builder(
        Credentials::new("fixture-app-key", "fixture-app-secret").expect("fixture credentials"),
        Endpoints::custom(&server.base_url()).expect("fixture endpoints"),
    )
    .rate_limiter(limiter.clone())
    .build()
    .expect("fixture client");
    let accounts = server
        .mock_async(|when, then| {
            when.method(GET).path("/trading/accounts/list");
            then.status(200).json_body(json!([]));
        })
        .await;
    assert!(matches!(
        client.account_list().await,
        Err(Error::AuthenticationRequired)
    ));
    accounts.assert_calls_async(0).await;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled":false}));
        })
        .await;
    let instruments = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/instruments/stocks/profiles/list")
                .query_param("category", "US_STOCK");
            then.status(200).json_body(json!({"data":[]}));
        })
        .await;
    let balance = server.mock_async(|when,then| {
        when.method(GET).path("/trading/assets/balances/get").query_param("account_id",account().as_str());
        then.status(200).json_body(json!({"total_asset_currency":"USD","total_cash_balance":"0","total_market_value":"0","total_unrealized_profit_loss":"0","account_currency_assets":[]}));
    }).await;
    let positions = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/assets/positions/list")
                .query_param("account_id", account().as_str());
            then.status(200).json_body(json!([]));
        })
        .await;
    client.authenticate().await.expect("fixture authentication");
    assert_eq!(
        client.account_list().await.expect("fixture accounts"),
        [] as [webull_client::trading_account::Account; 0]
    );
    assert!(limiter.try_acquire(RateLimitKind::AccountList).is_err());
    assert_eq!(
        client
            .account_balance(&account())
            .await
            .expect("fixture balance")
            .balance
            .total_cash_balance,
        Decimal::ZERO
    );
    assert!(limiter.try_acquire(RateLimitKind::AccountBalance).is_err());
    assert_eq!(
        client
            .account_positions(&account())
            .await
            .expect("fixture positions")
            .positions,
        [] as [webull_client::trading_account::AccountPosition; 0]
    );
    assert!(
        limiter
            .try_acquire(RateLimitKind::AccountPositions)
            .is_err()
    );
    let request = StockInstrumentRequest::builder()
        .build()
        .expect("fixture request");
    assert_eq!(
        client
            .stock_instruments(&request)
            .await
            .expect("fixture instrument profiles")
            .data,
        [] as [webull_client::trading_account::StockInstrument; 0]
    );
    assert!(limiter.try_acquire(RateLimitKind::Instruments).is_err());
    config.assert_async().await;
    accounts.assert_async().await;
    positions.assert_async().await;
    balance.assert_async().await;
    instruments.assert_async().await;
}

#[tokio::test]
async fn malformed_money_and_identity_responses_are_decode_failures() {
    let server = MockServer::start_async().await;
    let client = fixture_client(&server).await;
    let requested = account();
    for amount in [
        json!(0.5),
        json!("0.123456789012345678901234567890123"),
        json!("not-a-number"),
        json!(null),
    ] {
        let mock=server.mock_async(|when,then|{
            when.method(GET).path("/trading/assets/balances/get").query_param("account_id",requested.as_str());
            then.status(200).json_body(json!({"total_asset_currency":"USD","total_cash_balance":amount,"total_market_value":"1","total_unrealized_profit_loss":"1","account_currency_assets":[]}));
        }).await;
        assert!(matches!(
            client.account_balance(&requested).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        mock.assert_async().await;
        mock.delete_async().await;
    }
    let mock = server
        .mock_async(|when, then| {
            when.method(GET).path("/trading/accounts/list");
            then.status(200).json_body(json!([{"account_id":""}]));
        })
        .await;
    assert!(matches!(
        client.account_list().await,
        Err(Error::HttpDecode { status: 200, .. })
    ));
    mock.assert_async().await;
    let unsolicited = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/trading/instruments/stocks/profiles/list");
            then.status(200)
                .json_body(json!({"data":[instrument("ZZZB","0002")]}));
        })
        .await;
    let request = StockInstrumentRequest::builder()
        .symbols(&[StockSymbol::new("ZZZA").expect("fixture symbol")])
        .build()
        .expect("fixture request");
    assert!(matches!(
        client.stock_instruments(&request).await,
        Err(Error::HttpDecode { status: 200, .. })
    ));
    unsolicited.assert_async().await;
}

#[tokio::test]
async fn named_account_and_instrument_objects_cannot_decode_from_positional_arrays() {
    let server = MockServer::start_async().await;
    let client = fixture_client(&server).await;
    let requested = account();
    let list = server
        .mock_async(|when, then| {
            when.method(GET).path("/trading/accounts/list");
            then.status(200).json_body(json!([[
                "user",
                requested.as_str(),
                "number",
                "CASH",
                "INDIVIDUAL_CASH"
            ]]));
        })
        .await;
    assert!(matches!(
        client.account_list().await,
        Err(Error::HttpDecode { status: 200, .. })
    ));
    list.assert_async().await;
    let positions = server
        .mock_async(|when, then| {
            when.method(GET).path("/trading/assets/positions/list");
            then.status(200).json_body(json!([[
                "position", "USD", "1", "ZZZA", "EQUITY", "2", "1", "1"
            ]]));
        })
        .await;
    assert!(matches!(
        client.account_positions(&requested).await,
        Err(Error::HttpDecode { status: 200, .. })
    ));
    positions.assert_async().await;
    for body in [
        json!(["USD", "1", "2", "3", []]),
        json!({"total_asset_currency":"USD","total_cash_balance":"1","total_market_value":"2","total_unrealized_profit_loss":"3","account_currency_assets":[["USD","1","2","3","4"]]}),
    ] {
        let endpoint = server
            .mock_async(|when, then| {
                when.method(GET).path("/trading/assets/balances/get");
                then.status(200).json_body(body.clone());
            })
            .await;
        assert!(matches!(
            client.account_balance(&requested).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        endpoint.assert_async().await;
        endpoint.delete_async().await;
    }
    let request = StockInstrumentRequest::builder()
        .build()
        .expect("fixture request");
    let mut row = vec![
        json!(null),
        json!("0001"),
        json!(null),
        json!("US_STOCK"),
        json!("ZZZA"),
    ];
    row.resize(20, serde_json::Value::Null);
    for body in [json!([[], null]), json!({"data":[row]})] {
        let endpoint = server
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/trading/instruments/stocks/profiles/list");
                then.status(200).json_body(body.clone());
            })
            .await;
        assert!(matches!(
            client.stock_instruments(&request).await,
            Err(Error::HttpDecode { status: 200, .. })
        ));
        endpoint.assert_async().await;
        endpoint.delete_async().await;
    }
}
