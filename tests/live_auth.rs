// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Deliberate, ignored, live authentication probes.

#![cfg(feature = "live-tests")]

use std::{
    env,
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use webull_client::{AccessToken, Authentication, Client, Credentials, Endpoints};
use zeroize::Zeroizing;

const DEFAULT_TOKEN_FILE: &str = ".webull-token.json";

#[derive(Deserialize, Serialize)]
struct CachedToken {
    token: String,
    expires_at_ms: i64,
}

fn live_credentials() -> Credentials {
    let _ = dotenvy::dotenv();
    let app_key = env::var("WEBULL_KEY")
        .or_else(|_| env::var("WEBULL_APP_KEY"))
        .unwrap_or_else(|_| panic!("WEBULL_KEY or WEBULL_APP_KEY must be supplied deliberately"));
    let app_secret = env::var("WEBULL_SECRET")
        .or_else(|_| env::var("WEBULL_APP_SECRET"))
        .unwrap_or_else(|_| {
            panic!("WEBULL_SECRET or WEBULL_APP_SECRET must be supplied deliberately")
        });
    Credentials::new(app_key, app_secret)
        .unwrap_or_else(|error| panic!("live credential shape is invalid: {error}"))
}

fn live_endpoints() -> Endpoints {
    let _ = dotenvy::dotenv();
    match env::var("WEBULL_ENVIRONMENT") {
        Ok(value)
            if value.eq_ignore_ascii_case("prod") || value.eq_ignore_ascii_case("production") =>
        {
            Endpoints::au_production()
        }
        Ok(value) if value.eq_ignore_ascii_case("uat") || value.eq_ignore_ascii_case("test") => {
            Endpoints::au_test()
        }
        Ok(value) => panic!("WEBULL_ENVIRONMENT must be `prod` or `uat`, got {value:?}"),
        Err(env::VarError::NotPresent) => Endpoints::au_production(),
        Err(env::VarError::NotUnicode(_)) => {
            panic!("WEBULL_ENVIRONMENT must contain valid Unicode")
        }
    }
}

fn live_client() -> Client {
    Client::builder(live_credentials())
        .endpoints(live_endpoints())
        .request_timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_else(|error| panic!("live client configuration failed: {error}"))
}

fn token_file_path() -> PathBuf {
    env::var_os("WEBULL_TOKEN_FILE")
        .map_or_else(|| PathBuf::from(DEFAULT_TOKEN_FILE), PathBuf::from)
}

fn load_cached_token(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let cached: CachedToken = serde_json::from_slice(&bytes).ok()?;
    if cached.token.trim().is_empty() {
        return None;
    }
    Some(cached.token)
}

fn save_cached_token(path: &Path, token: &AccessToken) -> std::io::Result<()> {
    let serialized = Zeroizing::new(
        serde_json::to_vec(&CachedToken {
            token: token.expose_sensitive_token().to_owned(),
            expires_at_ms: token.expires_at().as_millisecond(),
        })
        .map_err(std::io::Error::other)?,
    );
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(&serialized)?;
    file.sync_all()
}

#[tokio::test]
#[ignore = "live: requires WEBULL_KEY and WEBULL_SECRET; read-only GET /openapi/config"]
async fn live_config_is_reachable() {
    let client = live_client();
    let _config = client
        .config()
        .await
        .unwrap_or_else(|error| panic!("live config request failed: {error}"));
}

#[tokio::test]
#[ignore = "live: requires WEBULL_KEY and WEBULL_SECRET; may require Webull app 2FA approval"]
async fn live_authenticate() {
    let timeout = env::var("WEBULL_TOKEN_WAIT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map_or_else(|| Duration::from_secs(30), Duration::from_secs);
    let token_path = token_file_path();
    let existing = load_cached_token(&token_path);
    let mut builder = Client::builder(live_credentials())
        .endpoints(live_endpoints())
        .request_timeout(Duration::from_secs(30))
        .token_wait_timeout(timeout);
    if let Some(token) = existing {
        builder = builder.existing_access_token(token);
    }
    let client = builder
        .build()
        .unwrap_or_else(|error| panic!("live client configuration failed: {error}"));
    let authentication = client
        .authenticate()
        .await
        .unwrap_or_else(|error| panic!("live authentication failed: {error}"));
    match authentication {
        Authentication::TokenNotRequired => {
            assert_eq!(client.token_status(), None);
            let _ = fs::remove_file(&token_path);
        }
        Authentication::Token(token) => {
            assert_eq!(token.status(), &webull_client::TokenStatus::Normal);
            assert_eq!(
                client.token_status(),
                Some(webull_client::TokenStatus::Normal)
            );
            save_cached_token(&token_path, &token)
                .unwrap_or_else(|error| panic!("failed to save the local token cache: {error}"));
        }
        _ => panic!("unexpected authentication variant"),
    }
}
