// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Fallible growth of zeroizing packet storage. Reallocation goes through a
//! new buffer so the old allocation is wiped before release.

use zeroize::Zeroizing;

use super::connection::MarketStreamError;

pub(super) fn append(
    buffer: &mut Zeroizing<Vec<u8>>,
    bytes: &[u8],
) -> Result<(), MarketStreamError> {
    let required = buffer
        .len()
        .checked_add(bytes.len())
        .ok_or(MarketStreamError::Allocation)?;
    if required > buffer.capacity() {
        let capacity = buffer.capacity().saturating_mul(2).max(required);
        let mut next = Zeroizing::new(Vec::new());
        next.try_reserve_exact(capacity)
            .map_err(|_| MarketStreamError::Allocation)?;
        next.extend_from_slice(buffer);
        *buffer = next;
    }
    buffer.extend_from_slice(bytes);
    Ok(())
}
