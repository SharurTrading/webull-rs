// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Zeroized app-key credentials.

use std::fmt;

use secrecy::{ExposeSecret, SecretString};

use crate::{
    Error,
    error::{ConfigurationError, CredentialField},
};

/// Webull application credentials used for request signing.
///
/// Both values are held in zeroizing storage and redacted from `Debug`. The
/// crate exposes no public secret getters; signing happens inside the client.
pub struct Credentials {
    app_key: SecretString,
    app_secret: SecretString,
}

impl Credentials {
    /// Creates credentials from a Webull app key and app secret.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when either value is empty, has
    /// leading or trailing whitespace, contains control characters, or when
    /// the app key cannot be represented as an HTTP header value.
    pub fn new(app_key: impl Into<String>, app_secret: impl Into<String>) -> Result<Self, Error> {
        let app_key = SecretString::from(app_key.into());
        let app_secret = SecretString::from(app_secret.into());
        validate_field(CredentialField::AppKey, app_key.expose_secret())?;
        validate_field(CredentialField::AppSecret, app_secret.expose_secret())?;
        if reqwest::header::HeaderValue::from_str(app_key.expose_secret()).is_err() {
            return Err(Error::Configuration(ConfigurationError::InvalidCredential(
                CredentialField::AppKey,
            )));
        }
        Ok(Self {
            app_key,
            app_secret,
        })
    }

    pub(crate) fn app_key(&self) -> &str {
        self.app_key.expose_secret()
    }

    pub(crate) fn app_secret(&self) -> &str {
        self.app_secret.expose_secret()
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Credentials")
            .field("app_key", &"[REDACTED]")
            .field("app_secret", &"[REDACTED]")
            .finish()
    }
}

fn validate_field(field: CredentialField, value: &str) -> Result<(), Error> {
    let error = Error::Configuration(match field {
        CredentialField::AppKey => ConfigurationError::InvalidCredential(CredentialField::AppKey),
        CredentialField::AppSecret => {
            ConfigurationError::InvalidCredential(CredentialField::AppSecret)
        }
    });
    if value.is_empty() || value.trim() != value || value.chars().any(char::is_control) {
        return Err(error);
    }
    if field == CredentialField::AppKey && value.bytes().any(|byte| !(0x21..=0x7e).contains(&byte))
    {
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_redact_both_values_in_debug_output() {
        let credentials = Credentials::new("synthetic-key", "synthetic-secret")
            .unwrap_or_else(|error| panic!("synthetic credentials must build: {error}"));
        let debug = format!("{credentials:?}");
        assert!(!debug.contains("synthetic-key"));
        assert!(!debug.contains("synthetic-secret"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn credentials_reject_empty_padded_and_control_values() {
        for result in [
            Credentials::new("", "secret"),
            Credentials::new(" key", "secret"),
            Credentials::new("key", ""),
            Credentials::new("key", "secret "),
            Credentials::new("key", "sec\nret"),
            Credentials::new("key with space", "secret"),
        ] {
            assert!(matches!(
                result,
                Err(Error::Configuration(ConfigurationError::InvalidCredential(
                    _
                )))
            ));
        }
    }
}
