// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Zeroized app-key credentials.

use std::fmt;

use secrecy::{ExposeSecret, SecretString};

use crate::core::{ConfigurationError, CredentialField, Error};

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
    /// The values are borrowed and validated before they are copied into
    /// zeroizing storage. A rejected value is left with the caller.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Configuration`] when either value is empty, has
    /// leading or trailing whitespace, or contains control characters. The app
    /// key must consist only of visible ASCII characters, because it is sent
    /// as an HTTP header value.
    pub fn new(app_key: &str, app_secret: &str) -> Result<Self, Error> {
        validate_field(CredentialField::AppKey, app_key)?;
        validate_field(CredentialField::AppSecret, app_secret)?;
        Ok(Self {
            app_key: SecretString::from(app_key),
            app_secret: SecretString::from(app_secret),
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
    let valid = match field {
        // Visible ASCII is exactly the subset of header values this crate
        // accepts for the app key; it also excludes padding and controls.
        CredentialField::AppKey => {
            !value.is_empty() && value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        }
        CredentialField::AppSecret => {
            !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
        }
    };
    if valid {
        Ok(())
    } else {
        Err(Error::Configuration(ConfigurationError::InvalidCredential(
            field,
        )))
    }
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

    #[test]
    fn credentials_reject_non_visible_ascii_app_keys_and_allow_internal_secret_spaces() {
        for key in ["k\u{e9}y", "key\u{7f}"] {
            assert!(matches!(
                Credentials::new(key, "secret"),
                Err(Error::Configuration(ConfigurationError::InvalidCredential(
                    CredentialField::AppKey
                )))
            ));
        }
        let credentials = Credentials::new("synthetic-key", "secret with internal spaces")
            .unwrap_or_else(|error| panic!("internal secret whitespace must be accepted: {error}"));
        assert_eq!(credentials.app_key(), "synthetic-key");
        assert_eq!(credentials.app_secret(), "secret with internal spaces");
    }

    #[test]
    fn credentials_new_borrows_values_and_leaves_rejected_values_with_the_caller() {
        let app_key = "invalid key".to_owned();
        let app_secret = "synthetic-secret".to_owned();
        let error = Credentials::new(&app_key, &app_secret)
            .err()
            .unwrap_or_else(|| panic!("invalid app key must be rejected"));
        assert!(matches!(
            error,
            Error::Configuration(ConfigurationError::InvalidCredential(
                CredentialField::AppKey
            ))
        ));
        assert_eq!(app_key, "invalid key");
        assert_eq!(app_secret, "synthetic-secret");
    }
}
