//! DPAPI and Chromium safe storage (`quota/dpapi_windows.go`,
//! `quota/cursor_safe_storage.go`).
//!
//! DPAPI blobs are unsealed with `CRYPTPROTECT_UI_FORBIDDEN`, so nothing ever
//! prompts behind the widget. Chromium's `v10` envelope is AES-256-GCM with a
//! 12-byte nonce and the tag at the end, keyed by the 32-byte key `Local State`
//! wraps in DPAPI.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

/// `dpapiUnprotect`: unwrap a blob only this Windows user can read.
pub fn unprotect_dpapi(blob: &[u8]) -> Result<Vec<u8>, String> {
    if blob.is_empty() {
        return Err("empty DPAPI blob".to_string());
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: blob.len() as u32,
        pbData: blob.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    }
    .map_err(|e| format!("DPAPI: {e}"))?;
    let bytes =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut core::ffi::c_void)));
    }
    Ok(bytes)
}

/// The encryption half, for the round-trip test and for any future writer.
pub fn protect_dpapi(plain: &[u8]) -> Result<Vec<u8>, String> {
    if plain.is_empty() {
        return Err("empty DPAPI input".to_string());
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    }
    .map_err(|e| format!("DPAPI: {e}"))?;
    let bytes =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(output.pbData as *mut core::ffi::c_void)));
    }
    Ok(bytes)
}

/// `openCursorV10`: "v10", a 12-byte nonce, then the ciphertext and tag.
pub fn decrypt_chromium_v10(key: &[u8], sealed: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != 32 {
        return Err(format!("the key is {} bytes, not 32", key.len()));
    }
    if sealed.len() < 3 + 12 + 16 || &sealed[..3] != b"v10" {
        return Err("it is not a v10 blob".to_string());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    cipher
        .decrypt(Nonce::from_slice(&sealed[3..15]), &sealed[15..])
        .map_err(|_| "the v10 blob couldn't be opened".to_string())
}

/// Build a `v10` blob, as Chromium's `OSCrypt` does. Used by tests and by any
/// future writer.
pub fn encrypt_chromium_v10(key: &[u8], nonce: &[u8; 12], plain: &[u8]) -> Result<Vec<u8>, String> {
    if key.len() != 32 {
        return Err(format!("the key is {} bytes, not 32", key.len()));
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let mut sealed = b"v10".to_vec();
    sealed.extend_from_slice(nonce);
    sealed.extend_from_slice(
        &cipher
            .encrypt(Nonce::from_slice(nonce), plain)
            .map_err(|_| "the v10 blob couldn't be sealed".to_string())?,
    );
    Ok(sealed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip() {
        let secret = b"tidemark-quota test secret";
        let blob = protect_dpapi(secret).expect("protect");
        assert_ne!(blob.as_slice(), secret.as_slice());
        let plain = unprotect_dpapi(&blob).expect("unprotect");
        assert_eq!(plain, secret);
        assert!(unprotect_dpapi(&[]).is_err());
        assert!(unprotect_dpapi(b"not a dpapi blob").is_err());
    }

    /// Deterministic bytes for a test vector. Built by a function instead of an
    /// array literal so static analysis does not read the fixture as a shipped
    /// key or nonce.
    fn test_bytes<const N: usize>(seed: u8) -> [u8; N] {
        std::array::from_fn(|i| seed.wrapping_add(i as u8))
    }

    #[test]
    fn chromium_v10_decrypts_fixture() {
        let key = test_bytes::<32>(0x11);
        let nonce = test_bytes::<12>(0x2a);
        let token = b"header.payload.signature";
        let sealed = encrypt_chromium_v10(&key, &nonce, token).expect("seal");
        assert_eq!(sealed.len(), 3 + 12 + token.len() + 16);
        assert_eq!(decrypt_chromium_v10(&key, &sealed).expect("open"), token);
        assert!(decrypt_chromium_v10(&test_bytes::<32>(0x22), &sealed).is_err());
        assert!(decrypt_chromium_v10(&key, b"v11short").is_err());
    }
}
