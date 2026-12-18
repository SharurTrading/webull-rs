// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Deliberately-invoked Webull authentication probe. Not part of offline tests.
//!
//! Loads repository-local `.env` credentials, contacts Webull, waits up to 30
//! seconds for Webull app approval when required, and caches the verified
//! token in `.webull-token.json` (mode `0600`) so repeated runs reuse it. An
//! expired or malformed cache entry is ignored and zeroized. The library
//! itself never reads `.env` files or persists secrets.
//!
//! Run: `cargo run --example live_auth --features live-tests`
//! Optional: `WEBULL_REGION` (an official region id; this example defaults to
//! `au` for convenience), `WEBULL_ENVIRONMENT=prod` (or `uat`),
//! `WEBULL_TOKEN_WAIT_SECONDS`, and `WEBULL_TOKEN_FILE`. The library itself
//! has no default region; the AU default exists only in this example.

use std::{
    env,
    fs::{self, OpenOptions},
    io::{ErrorKind, Write as _},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use webull_client::{
    AccessToken, Authentication, Client, Credentials, Endpoints, Environment, Region, TokenStatus,
};
use zeroize::Zeroizing;

const DEFAULT_TOKEN_FILE: &str = ".webull-token.json";
const DEFAULT_TOKEN_WAIT_SECONDS: u64 = 30;

#[derive(Deserialize)]
struct CachedToken {
    token: String,
    expires_at_ms: i64,
}

#[derive(Serialize)]
struct CachedTokenRef<'a> {
    token: &'a str,
    expires_at_ms: i64,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("live authentication failed: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<String, String> {
    let _ = dotenvy::dotenv();
    let timeout = token_wait_timeout()?;
    let token_path = token_file_path();
    let mut builder = Client::builder(live_credentials()?, live_endpoints()?)
        .request_timeout(Duration::from_secs(30))
        .token_wait_timeout(timeout);
    if let Some(token) = load_cached_token(&token_path) {
        builder = builder.existing_access_token(token);
    }
    let client = builder
        .build()
        .map_err(|error| format!("live client configuration failed: {error}"))?;
    let authentication = client
        .authenticate()
        .await
        .map_err(|error| format!("live authentication failed: {error}"))?;
    match authentication {
        Authentication::TokenNotRequired => {
            remove_cached_token(&token_path)?;
            Ok("authenticated: token not required; signed requests only".to_owned())
        }
        Authentication::Token(token) => {
            if token.status() != &TokenStatus::Normal {
                return Err(format!("unexpected token status: {}", token.status()));
            }
            save_cached_token(&token_path, &token)
                .map_err(|error| format!("failed to save the local token cache: {error}"))?;
            Ok(format!(
                "authenticated: token status={} expires_at={}",
                token.status(),
                token.expires_at()
            ))
        }
        _ => Err("unexpected authentication result".to_owned()),
    }
}

fn token_wait_timeout() -> Result<Duration, String> {
    match env::var("WEBULL_TOKEN_WAIT_SECONDS") {
        Ok(value) => value.parse::<u64>().map(Duration::from_secs).map_err(|_| {
            "WEBULL_TOKEN_WAIT_SECONDS must be an integer number of seconds".to_owned()
        }),
        Err(env::VarError::NotPresent) => Ok(Duration::from_secs(DEFAULT_TOKEN_WAIT_SECONDS)),
        Err(env::VarError::NotUnicode(_)) => {
            Err("WEBULL_TOKEN_WAIT_SECONDS must contain valid Unicode".to_owned())
        }
    }
}

fn live_credentials() -> Result<Credentials, String> {
    let app_key = env::var("WEBULL_KEY")
        .or_else(|_| env::var("WEBULL_APP_KEY"))
        .map_err(|_| "WEBULL_KEY or WEBULL_APP_KEY must be supplied deliberately".to_owned())?;
    let app_secret = env::var("WEBULL_SECRET")
        .or_else(|_| env::var("WEBULL_APP_SECRET"))
        .map_err(|_| {
            "WEBULL_SECRET or WEBULL_APP_SECRET must be supplied deliberately".to_owned()
        })?;
    Credentials::new(app_key, app_secret)
        .map_err(|error| format!("live credential shape is invalid: {error}"))
}

fn live_endpoints() -> Result<Endpoints, String> {
    // The AU default is an example convenience only; the library requires an
    // explicit region and environment.
    let region = match env::var("WEBULL_REGION") {
        Ok(value) => Region::from_id(&value)
            .ok_or_else(|| format!("WEBULL_REGION must be a supported region id, got {value:?}"))?,
        Err(env::VarError::NotPresent) => Region::Au,
        Err(env::VarError::NotUnicode(_)) => {
            return Err("WEBULL_REGION must contain valid Unicode".to_owned());
        }
    };
    let environment = match env::var("WEBULL_ENVIRONMENT") {
        Ok(value)
            if value.eq_ignore_ascii_case("prod") || value.eq_ignore_ascii_case("production") =>
        {
            Environment::Production
        }
        Ok(value) if value.eq_ignore_ascii_case("uat") || value.eq_ignore_ascii_case("test") => {
            Environment::Test
        }
        Ok(value) => {
            return Err(format!(
                "WEBULL_ENVIRONMENT must be `prod` or `uat`, got {value:?}"
            ));
        }
        Err(env::VarError::NotPresent) => Environment::Production,
        Err(env::VarError::NotUnicode(_)) => {
            return Err("WEBULL_ENVIRONMENT must contain valid Unicode".to_owned());
        }
    };
    Endpoints::new(region, environment)
        .map_err(|error| format!("live endpoint configuration failed: {error}"))
}

fn token_file_path() -> PathBuf {
    env::var_os("WEBULL_TOKEN_FILE")
        .map_or_else(|| PathBuf::from(DEFAULT_TOKEN_FILE), PathBuf::from)
}

fn load_cached_token(path: &Path) -> Option<String> {
    let bytes = Zeroizing::new(fs::read(path).ok()?);
    let cached: CachedToken = serde_json::from_slice(&bytes).ok()?;
    if cached.token.trim().is_empty() || cache_is_expired(cached.expires_at_ms) {
        drop(Zeroizing::new(cached.token));
        return None;
    }
    Some(cached.token)
}

fn cache_is_expired(expires_at_ms: i64) -> bool {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok());
    now_ms.is_some_and(|now| expires_at_ms <= now)
}

fn save_cached_token(path: &Path, token: &AccessToken) -> std::io::Result<()> {
    let serialized = Zeroizing::new(
        serde_json::to_vec(&CachedTokenRef {
            token: token.expose_sensitive_token(),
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

fn remove_cached_token(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("failed to remove cached token: {error}")),
    }
}
