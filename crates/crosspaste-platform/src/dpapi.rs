//! Windows DPAPI, current-user scope, no extra entropy: what the Kotlin app gets from JNA's
//! `Crypt32Util.cryptProtectData(data)` / `cryptUnprotectData(data)`.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob(data)?;
    let mut output = empty_blob();
    // SAFETY: `input` points at `data`, which outlives the call; `output` is written by the
    // call and freed by `take`.
    let ok = unsafe {
        CryptProtectData(
            &input,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        tracing::warn!(error = %err, "Windows DPAPI CryptProtectData failed");
        return Err(err);
    }
    Ok(take(output))
}

pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob(data)?;
    let mut output = empty_blob();
    // SAFETY: as in `protect`.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        tracing::warn!(error = %err, "Windows DPAPI CryptUnprotectData failed");
        return Err(err);
    }
    Ok(take(output))
}

fn blob(data: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    let len =
        u32::try_from(data.len()).map_err(|_| io::Error::other("data too large for DPAPI"))?;
    Ok(CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: data.as_ptr().cast_mut(),
    })
}

fn empty_blob() -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    }
}

/// Copies a DPAPI output blob and releases it with `LocalFree`.
fn take(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if blob.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: DPAPI returned `cbData` bytes at a non-null `pbData`, allocated with `LocalAlloc`.
    unsafe {
        let bytes = std::slice::from_raw_parts(blob.pbData, blob.cbData as usize).to_vec();
        LocalFree(blob.pbData.cast());
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let data = b"secure key pair bytes";
        let protected = protect(data).unwrap();
        assert_ne!(protected.as_slice(), data);
        assert_eq!(unprotect(&protected).unwrap(), data);
        assert!(unprotect(b"not a dpapi blob").is_err());
    }
}
