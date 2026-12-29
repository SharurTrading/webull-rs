// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Hong Kong account execution history using synthetic loopback responses.

use std::time::Duration;

use httpmock::prelude::*;
use serde_json::{Value, json};
use webull_client::{
    Client, Credentials, Date, Decimal, Endpoints, Environment, Error, RateLimit, RateLimitConfig,
    RateLimitKind, RateLimiter, Region, Timestamp, ValidationError,
    trading_account::AccountId,
    trading_orders::{
        ClientOrderId, ExecutionId, ExecutionOrderType, ExecutionStatus, ExecutionType,
        OrderExecutionsRequest, OrderRequestError, OrderSide,
    },
};

const PATH: &str = "/trading/orders/executions/list";
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn row() -> Value {
    json!({
        "execution_id": "000EXE-1", "order_id": "000O-1", "client_order_id": "client-1",
        "symbol": "AAPL", "execution_time": "2025-08-01T09:30:00.123Z",
        "status": "PARTIAL_FILLED", "execution_type": "PARTIAL_FILL",
        "side": "BUY", "order_type": "LIMIT", "total_quantity": "100",
        "limit_price": "150.00", "filled_quantity": "12.12345678901234567890123456",
        "filled_price": "149.95", "leaves_qty": "51", "total_filled_qty": "49"
    })
}

async fn fixture(
    server: &MockServer,
    region: Region,
    limit: usize,
) -> TestResult<(Client, RateLimiter)> {
    let limiter = RateLimiter::new(
        RateLimitConfig::default()
            .with_order_query(RateLimit::new(limit, Duration::from_secs(60))?),
    );
    let client = Client::builder(
        Credentials::new("synthetic-key", "synthetic-secret")?,
        Endpoints::custom_for_region(region, Environment::Test, &server.base_url())?,
    )
    .rate_limiter(limiter.clone())
    .build()?;
    let config = server
        .mock_async(|when, then| {
            when.method(GET).path("/openapi/config");
            then.status(200)
                .json_body(json!({"token_check_enabled": false}));
        })
        .await;
    client.authenticate().await?;
    config.assert_async().await;
    Ok((client, limiter))
}

#[tokio::test]
async fn signed_execution_pages_preserve_per_execution_and_cumulative_values() -> TestResult {
    let server = MockServer::start_async().await;
    let (client, limiter) = fixture(&server, Region::Hk, 2).await?;
    let first = server
        .mock_async(|when, then| {
            when.method(GET)
                .path(PATH)
                .header("x-version", "v3")
                .header_exists("x-signature")
                .header("x-signature-algorithm", "HMAC-SHA256")
                .query_param("account_id", "account-1")
                .query_param("client_order_id", "client-1")
                .query_param("start_date", "2025-07-25")
                .query_param("end_date", "2025-08-01")
                .query_param_missing("pagination_key");
            then.status(200)
                .json_body(json!({"data": [row()], "pagination_key": "a+b/c=="}));
        })
        .await;
    let mut expired = row();
    expired["execution_id"] = "000EXE-2".into();
    expired["status"] = "CANCELED".into();
    expired["execution_type"] = "EXPIRED".into();
    expired.as_object_mut().unwrap().remove("filled_quantity");
    expired.as_object_mut().unwrap().remove("filled_price");
    let second = server
        .mock_async(|when, then| {
            when.method(GET)
                .path(PATH)
                .query_param("account_id", "account-1")
                .query_param("client_order_id", "client-1")
                .query_param("start_date", "2025-07-25")
                .query_param("end_date", "2025-08-01")
                .query_param("pagination_key", "a+b/c==");
            then.status(200).json_body(json!({"data": [expired]}));
        })
        .await;
    let request = OrderExecutionsRequest::builder(AccountId::new("account-1")?)
        .client_order_id(ClientOrderId::new("client-1")?)
        .date_range(Date::new(2025, 7, 25)?, Date::new(2025, 8, 1)?);
    let page = client.order_executions(&request.clone().build()?).await?;
    assert_eq!(page.data.len(), 1);
    let execution = &page.data[0];
    assert_eq!(execution.execution_id.as_str(), "000EXE-1");
    assert_eq!(execution.order_id.as_str(), "000O-1");
    assert_eq!(execution.client_order_id.as_str(), "client-1");
    assert_eq!(execution.symbol.as_str(), "AAPL");
    assert_eq!(
        execution.execution_time,
        "2025-08-01T09:30:00.123Z".parse::<Timestamp>()?
    );
    assert_eq!(execution.status, ExecutionStatus::PartialFilled);
    assert_eq!(execution.execution_type, ExecutionType::PartialFill);
    assert_eq!(execution.side, OrderSide::Buy);
    assert_eq!(execution.order_type, ExecutionOrderType::Limit);
    assert_eq!(execution.total_quantity, Some(Decimal::from(100)));
    assert_eq!(execution.limit_price, Some(Decimal::from(150)));
    assert_eq!(
        execution.filled_quantity,
        Some(Decimal::from_str_exact("12.12345678901234567890123456")?)
    );
    assert_eq!(execution.filled_price, Some(Decimal::new(14_995, 2)));
    assert_eq!(execution.leaves_qty, Some(Decimal::from(51)));
    assert_eq!(execution.total_filled_qty, Some(Decimal::from(49)));
    let key = page.pagination_key.unwrap();
    assert_eq!(key.as_str(), "a+b/c==");
    let page = client
        .order_executions(&request.pagination_key(key).build()?)
        .await?;
    assert_eq!(page.data[0].status, ExecutionStatus::Canceled);
    assert_eq!(page.data[0].execution_type, ExecutionType::Expired);
    assert_eq!(page.data[0].filled_quantity, None);
    assert_eq!(page.data[0].filled_price, None);
    assert_eq!(page.pagination_key, None);
    assert!(limiter.try_acquire(RateLimitKind::OrderQuery).is_err());
    first.assert_async().await;
    second.assert_async().await;
    Ok(())
}

#[test]
fn execution_filters_only_accept_ordered_four_digit_calendar_dates() -> TestResult {
    let filters = OrderExecutionsRequest::builder(AccountId::new("account-1")?);
    let date = Date::new(2025, 7, 25)?;
    for (start, end) in [
        (date, Date::new(2025, 7, 24)?),
        (Date::new(-1, 1, 1)?, date),
    ] {
        assert_eq!(
            filters.clone().date_range(start, end).build().unwrap_err(),
            OrderRequestError::ExecutionDates
        );
    }
    for invalid in ["", "a b", "a\nb"] {
        assert_eq!(
            ExecutionId::new(invalid).unwrap_err(),
            OrderRequestError::ExecutionId
        );
    }
    assert!(!format!("{:?}", ExecutionId::new("sensitive-id")?).contains("sensitive-id"));
    Ok(())
}

#[tokio::test]
async fn other_regions_refuse_before_order_rate_admission_or_transmission() -> TestResult {
    let server = MockServer::start_async().await;
    let (client, limiter) = fixture(&server, Region::Au, 1).await?;
    let route = server
        .mock_async(|when, then| {
            when.path(PATH);
            then.status(200).json_body(json!({"data": []}));
        })
        .await;
    let request = OrderExecutionsRequest::builder(AccountId::new("account-1")?).build()?;
    assert!(matches!(
        client.order_executions(&request).await,
        Err(Error::Validation(
            ValidationError::UnsupportedRegionalCapability {
                region: Region::Au,
                ..
            }
        ))
    ));
    assert!(limiter.try_acquire(RateLimitKind::OrderQuery).is_ok());
    route.assert_calls_async(0).await;
    Ok(())
}

#[tokio::test]
async fn unfiltered_queries_use_provider_defaults_and_preserve_unknown_evidence() -> TestResult {
    let server = MockServer::start_async().await;
    let (client, _) = fixture(&server, Region::Hk, 1).await?;
    let mut unknown = row();
    unknown["status"] = "FUTURE_STATUS".into();
    unknown["execution_type"] = "FUTURE_EXECUTION".into();
    unknown["order_type"] = "MARKET".into();
    unknown["limit_price"] = "".into();
    let route = server
        .mock_async(|when, then| {
            when.method(GET)
                .path(PATH)
                .query_param("account_id", "account-1")
                .query_param_missing("client_order_id")
                .query_param_missing("pagination_key")
                .query_param_missing("start_date")
                .query_param_missing("end_date");
            then.status(200).json_body(json!({"data": [unknown]}));
        })
        .await;
    let page = client
        .order_executions(&OrderExecutionsRequest::builder(AccountId::new("account-1")?).build()?)
        .await?;
    let observation = &page.data[0];
    assert_eq!(observation.limit_price, None);
    assert!(
        matches!(&observation.status, ExecutionStatus::Unknown(code) if code.expose_sensitive_text() == "FUTURE_STATUS")
    );
    assert!(
        matches!(&observation.execution_type, ExecutionType::Unknown(code) if code.expose_sensitive_text() == "FUTURE_EXECUTION")
    );
    assert!(!format!("{page:?}").contains("FUTURE_"));
    route.assert_async().await;
    Ok(())
}

#[tokio::test]
async fn reject_malformed_or_misattributed_execution_records() -> TestResult {
    let server = MockServer::start_async().await;
    let (client, _) = fixture(&server, Region::Hk, 64).await?;
    let date = Date::new(2025, 8, 1)?;
    let request = OrderExecutionsRequest::builder(AccountId::new("account-1")?)
        .client_order_id(ClientOrderId::new("client-1")?)
        .date_range(date, date)
        .build()?;
    let mut invalid = vec![
        json!({}),
        json!([[]]),
        json!({"data":[[]]}),
        json!({"data":[], "pagination_key":""}),
    ];
    for (field, malformed) in [
        ("client_order_id", json!("wrong")),
        ("order_id", json!("")),
        ("execution_id", json!("bad id")),
        ("symbol", json!("")),
        ("status", json!("")),
        ("execution_type", json!("")),
        ("execution_time", json!("2025-08-01T09:30:00.1001Z")),
        ("execution_time", json!("2025-08-01T09:30:00.123+01:00")),
        ("execution_time", json!("2025-08-02T09:30:00.123Z")),
        ("filled_quantity", json!(5)),
        ("filled_price", json!("0.12345678901234567890123456789")),
        ("leaves_qty", json!("bad")),
        ("total_filled_qty", json!("-1")),
    ] {
        let mut broken = row();
        broken[field] = malformed;
        invalid.push(json!({"data":[row(), broken]}));
    }
    for (index, body) in invalid.into_iter().enumerate() {
        let route = server
            .mock_async(|when, then| {
                when.method(GET).path(PATH);
                then.status(200).json_body(body);
            })
            .await;
        let outcome = client.order_executions(&request).await;
        assert!(
            matches!(
                &outcome,
                Err(Error::HttpDecode {
                    operation: "order_executions",
                    status: 200,
                    ..
                })
            ),
            "invalid case {index}: {outcome:?}"
        );
        route.assert_async().await;
        route.delete_async().await;
    }
    Ok(())
}
