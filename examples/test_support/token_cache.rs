// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Operator-authorized opt-in cache for local test probes only.

use std::{env, fs, io::Read, path::Path};

use serde::{Deserialize, Deserializer, Serialize};
use webull_client::{AccessToken, Timestamp};
use zeroize::Zeroizing;

const CACHE: &str = ".webull-token.json";

#[derive(Deserialize)]
struct CachedToken {
    #[serde(deserialize_with = "secret_text")]
    token: Zeroizing<String>,
    expires_at_ms: i64,
}

fn secret_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Zeroizing<String>, D::Error> {
    String::deserialize(deserializer).map(Zeroizing::new)
}

fn enabled() -> bool {
    env::var_os("WEBULL_TEST_TOKEN_CACHE").is_some_and(|value| value == "1")
}

pub(crate) fn caller_access_token() -> Result<Option<Zeroizing<String>>, String> {
    match env::var("WEBULL_ACCESS_TOKEN") {
        Ok(value) => Ok(Some(Zeroizing::new(value))),
        Err(env::VarError::NotPresent) if enabled() => read_cache(Path::new(CACHE)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => {
            Err("WEBULL_ACCESS_TOKEN must contain valid Unicode".to_owned())
        }
    }
}

#[cfg(unix)]
#[expect(
    clippy::verbose_bit_mask,
    reason = "the Unix permission mask explicitly denotes group and other access"
)]
fn private_metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    use std::os::unix::fs::PermissionsExt as _;
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.permissions().mode() & 0o077 == 0 => {
            Ok(Some(metadata))
        }
        Ok(_) => Err("test cache must be a private regular file".to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("test cache could not be inspected".to_owned()),
    }
}

#[cfg(not(unix))]
fn private_metadata(_: &Path) -> Result<Option<fs::Metadata>, String> {
    Err("test file cache requires Unix private file permissions".to_owned())
}

fn read_cache(path: &Path) -> Result<Option<Zeroizing<String>>, String> {
    let Some(metadata) = private_metadata(path)? else {
        return Ok(None);
    };
    let length =
        usize::try_from(metadata.len()).map_err(|_| "invalid test cache size".to_owned())?;
    if length > 1024 {
        return Err("invalid test cache size".to_owned());
    }
    let mut bytes = Zeroizing::new(vec![0; length]);
    let mut file = fs::File::open(path).map_err(|_| "test cache could not be opened".to_owned())?;
    file.read_exact(&mut bytes)
        .map_err(|_| "test cache could not be read".to_owned())?;
    let mut extra = Zeroizing::new([0_u8; 1]);
    if file
        .read(&mut *extra)
        .map_err(|_| "test cache could not be read".to_owned())?
        != 0
    {
        return Err("test cache changed while reading".to_owned());
    }
    let cached: CachedToken =
        serde_json::from_slice(&bytes).map_err(|_| "invalid test cache JSON".to_owned())?;
    if cached.expires_at_ms <= Timestamp::now().as_millisecond() {
        return Ok(None);
    }
    if cached.token.len() != 32 || !cached.token.as_bytes().iter().all(u8::is_ascii_hexdigit) {
        return Err("invalid test cache token".to_owned());
    }
    Ok(Some(cached.token))
}

#[derive(Serialize)]
struct TokenRecord<'a> {
    token: &'a str,
    expires_at_ms: i64,
}

pub(crate) fn save_test_token(token: &AccessToken) -> Result<(), String> {
    if !enabled() {
        return Ok(());
    }
    if !token.is_usable_at(Timestamp::now()) {
        return Err("refusing to cache an unusable test token".to_owned());
    }
    let mut body = Zeroizing::new(Vec::with_capacity(128));
    serde_json::to_writer(
        &mut *body,
        &TokenRecord {
            token: token.expose_sensitive_token(),
            expires_at_ms: token.expires_at().as_millisecond(),
        },
    )
    .map_err(|_| "test cache could not be encoded".to_owned())?;
    write_cache(Path::new(CACHE), &body)
}

#[cfg(unix)]
fn write_cache(path: &Path, body: &[u8]) -> Result<(), String> {
    use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
    let _previous = private_metadata(path)?;
    let temporary = path.with_extension("json.tmp");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(|_| "test cache temporary file could not be created".to_owned())?;
    let written = file.write_all(body).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
        return Err("test cache could not be saved".to_owned());
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_cache(_: &Path, _: &[u8]) -> Result<(), String> {
    Err("test file cache requires Unix private file permissions".to_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    #[test]
    fn synthetic_cache_round_trip_requires_private_regular_file() {
        let mut suffix = [0_u8; 8];
        getrandom::fill(&mut suffix).unwrap_or_else(|error| panic!("fixture entropy: {error}"));
        let directory =
            env::temp_dir().join(format!("webull-test-cache-{}", u64::from_le_bytes(suffix)));
        fs::create_dir(&directory).unwrap_or_else(|error| panic!("fixture directory: {error}"));
        let path = directory.join("test.json");
        let body = br#"{"token":"11111111111111111111111111111111","expires_at_ms":4102444800000}"#;
        write_cache(&path, body).unwrap_or_else(|error| panic!("fixture cache: {error}"));
        let observed = read_cache(&path).unwrap_or_else(|error| panic!("fixture read: {error}"));
        assert_eq!(
            observed.as_ref().map(|token| token.as_str()),
            Some("11111111111111111111111111111111")
        );
        let mode = fs::metadata(&path)
            .unwrap_or_else(|error| panic!("fixture metadata: {error}"))
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
        let link = directory.join("link.json");
        symlink(&path, &link).unwrap_or_else(|error| panic!("fixture symlink: {error}"));
        assert!(read_cache(&link).is_err());
        fs::remove_file(&link).unwrap_or_else(|error| panic!("fixture cleanup: {error}"));
        fs::remove_file(&path).unwrap_or_else(|error| panic!("fixture cleanup: {error}"));
        fs::remove_dir(directory).unwrap_or_else(|error| panic!("fixture cleanup: {error}"));
    }
}
