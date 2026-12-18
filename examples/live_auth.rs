// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Deliberately-invoked, read-only Webull configuration probe.
//!
//! Run: `cargo run --example live_auth --features live-tests`
//!
//! To request token creation/verification explicitly, append `-- --authenticate`.
//! The example accepts caller-supplied `WEBULL_ACCESS_TOKEN` for reuse in that
//! flow and never displays a received token. For local testing only,
//! `WEBULL_TEST_TOKEN_CACHE=1` enables the ignored private file cache.
//!
//! Credentials are supplied through environment variables or `.env` by this
//! standalone example. The library itself never reads `.env` or persists
//! secrets. Optional settings: `WEBULL_REGION` (defaults to `au` in this
//! example only), `WEBULL_ENVIRONMENT=prod` (or `uat`), and
//! `WEBULL_TOKEN_WAIT_SECONDS` for an explicit authentication attempt.

use std::{env, ffi::OsString, path::PathBuf, process::ExitCode, time::Duration};

use webull_client::{
    Authentication, Client, Credentials, Endpoints, Environment, Error, Region, StaticResolver,
};
use zeroize::Zeroizing;

mod test_support;

const DEFAULT_TOKEN_WAIT_SECONDS: u64 = 30;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Config,
    Authenticate,
}

fn parse_mode(args: impl IntoIterator<Item = OsString>) -> Result<Mode, &'static str> {
    let mut args = args.into_iter();
    match (args.next(), args.next()) {
        (None, None) => Ok(Mode::Config),
        (Some(arg), None) if arg == "--authenticate" => Ok(Mode::Authenticate),
        _ => Err("usage: live_auth [--authenticate]"),
    }
}

fn main() -> ExitCode {
    let mode = match parse_mode(env::args_os().skip(1)) {
        Ok(mode) => mode,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::FAILURE;
        }
    };
    // dotenvy loads process environment variables. Complete that single-threaded
    // startup step before building a Tokio runtime or starting any HTTP tasks.
    let result = load_dotenv().and_then(|()| {
        let endpoints = live_endpoints()?;
        let resolver = test_support::resolve_before_runtime(&[endpoints.api_base()])?;
        run(mode, endpoints, resolver)
    });
    match result {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("live authentication probe failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(mode: Mode, endpoints: Endpoints, resolver: StaticResolver) -> Result<String, String> {
    let mut builder = Client::builder(live_credentials()?, endpoints)
        .resolver(resolver)
        .request_timeout(Duration::from_secs(30));
    if mode == Mode::Authenticate {
        builder = builder.token_wait_timeout(token_wait_timeout()?);
        if let Some(token) = test_support::caller_access_token()? {
            builder = builder.existing_access_token(token.as_str());
        }
    }
    let client = builder
        .build()
        .map_err(|error| describe_client_error(&error))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("failed to initialize live probe runtime ({})", error.kind()))?;
    match mode {
        Mode::Config => {
            let config = runtime
                .block_on(client.config())
                .map_err(|error| describe_client_error(&error))?;
            Ok(format!(
                "config received: token checking enabled={}",
                config.token_check_enabled
            ))
        }
        Mode::Authenticate => {
            let authentication = runtime
                .block_on(client.authenticate())
                .map_err(|error| describe_client_error(&error))?;
            match authentication {
                Authentication::TokenNotRequired => {
                    Ok("authenticated: token not required; signed requests only".to_owned())
                }
                Authentication::Token(token) => {
                    test_support::save_test_token(&token)?;
                    Ok(format!(
                        "authenticated: token status={} expires_at={}",
                        token.status(),
                        token.expires_at()
                    ))
                }
                _ => Err("unexpected authentication result".to_owned()),
            }
        }
    }
}

fn describe_client_error(error: &Error) -> String {
    // Output only status and endpoint identity for remote error envelopes, even
    // when a provider code or request identifier contains unexpected text.
    match error {
        Error::Http {
            operation, status, ..
        } => format!("{operation} returned HTTP {status}"),
        Error::HttpBodyUnreadable {
            operation, status, ..
        } => {
            format!("{operation} returned HTTP {status}; body unreadable")
        }
        Error::TokenCheckFailed { source, .. } => {
            format!(
                "verification failed after token creation: {}",
                describe_client_error(source)
            )
        }
        _ => error.to_string(),
    }
}

fn load_dotenv() -> Result<(), String> {
    check_dotenv(dotenvy::dotenv())
}

fn check_dotenv(result: Result<PathBuf, dotenvy::Error>) -> Result<(), String> {
    match result {
        Ok(_) => Ok(()),
        Err(error) if error.not_found() => Ok(()),
        Err(error) => Err(format!(
            "failed to load .env: {}",
            describe_dotenv_error(&error)
        )),
    }
}

fn describe_dotenv_error(error: &dotenvy::Error) -> String {
    match error {
        dotenvy::Error::LineParse(_, error_index) => {
            format!("parse failure at index {error_index}; line contents withheld")
        }
        dotenvy::Error::Io(error) => format!("I/O failure ({})", error.kind()),
        dotenvy::Error::EnvVar(_) => "an environment variable value could not be loaded".to_owned(),
        _ => "unrecognized load failure".to_owned(),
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
    let app_key = Zeroizing::new(
        env::var("WEBULL_KEY")
            .or_else(|_| env::var("WEBULL_APP_KEY"))
            .map_err(|_| "WEBULL_KEY or WEBULL_APP_KEY must be supplied deliberately".to_owned())?,
    );
    let app_secret = Zeroizing::new(
        env::var("WEBULL_SECRET")
            .or_else(|_| env::var("WEBULL_APP_SECRET"))
            .map_err(|_| {
                "WEBULL_SECRET or WEBULL_APP_SECRET must be supplied deliberately".to_owned()
            })?,
    );
    Credentials::new(app_key.as_str(), app_secret.as_str())
        .map_err(|error| format!("live credential shape is invalid: {error}"))
}

fn live_endpoints() -> Result<Endpoints, String> {
    // The AU default is an example convenience only; the library requires an
    // explicit region and environment.
    let region = match env::var("WEBULL_REGION") {
        Ok(value) => Region::from_id(&value)
            .ok_or_else(|| "WEBULL_REGION must be a supported region id".to_owned())?,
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
        Ok(_) => {
            return Err("WEBULL_ENVIRONMENT must be `prod` or `uat`".to_owned());
        }
        Err(env::VarError::NotPresent) => Environment::Production,
        Err(env::VarError::NotUnicode(_)) => {
            return Err("WEBULL_ENVIRONMENT must contain valid Unicode".to_owned());
        }
    };
    Endpoints::new(region, environment)
        .map_err(|error| format!("live endpoint configuration failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_probe_requires_explicit_opt_in_to_token_creation() {
        assert_eq!(parse_mode([]), Ok(Mode::Config));
        assert_eq!(
            parse_mode([OsString::from("--authenticate")]),
            Ok(Mode::Authenticate)
        );
        assert!(parse_mode([OsString::from("--unrecognized")]).is_err());
        assert!(parse_mode([OsString::from("--authenticate"), OsString::from("other")]).is_err());
    }

    #[test]
    fn dotenv_not_found_is_ignored_and_other_failures_do_not_echo_line_contents() {
        assert!(check_dotenv(Err(dotenvy::Error::Io(std::io::ErrorKind::NotFound.into()))).is_ok());
        let line_secret = "WEBULL_SECRET=super-secret-value";
        let result = check_dotenv(Err(dotenvy::Error::LineParse(line_secret.to_owned(), 7)));
        let message = result
            .err()
            .unwrap_or_else(|| panic!("line parse failure must be reported"));
        assert!(message.contains("index 7"));
        assert!(!message.contains("WEBULL_SECRET"));
        assert!(!message.contains("super-secret-value"));
        assert!(
            check_dotenv(Err(dotenvy::Error::Io(
                std::io::ErrorKind::PermissionDenied.into()
            )))
            .is_err()
        );
        let var_error =
            std::env::VarError::NotUnicode(std::ffi::OsString::from("super-secret-value"));
        let result = check_dotenv(Err(dotenvy::Error::EnvVar(var_error)));
        let message = result
            .err()
            .unwrap_or_else(|| panic!("environment variable failure must be reported"));
        assert!(!message.contains("super-secret-value"));
    }
}
