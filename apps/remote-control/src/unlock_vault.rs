//! Controller-side DPAPI encrypted unlock credential store (Windows only).
//! Stores per-host PIN or password ciphertext under the current Windows user's
//! `%LOCALAPPDATA%\RemoteControl\unlock-vault.json`. Plaintext secrets are never
//! written to disk or logged, and are wiped from memory immediately after use.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    ptr,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

const ENTROPY: &[u8] = b"remote-control:unlock-vault:v1";
const MAX_SECRET_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VaultMeta {
    pub is_pin: bool,
    pub auto: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    is_pin: bool,
    auto: bool,
    ct: String,
}

#[derive(Default, Serialize, Deserialize)]
struct VaultFile {
    #[serde(default)]
    entries: BTreeMap<String, Entry>,
}

/// Wipes a String's heap bytes in place using volatile writes before clearing.
pub(crate) fn wipe_string(s: &mut String) {
    // SAFETY: writing zeros to every byte keeps UTF-8 validity and prevents dead-store elimination.
    unsafe {
        let bytes = s.as_bytes_mut();
        for b in bytes.iter_mut() {
            ptr::write_volatile(b, 0);
        }
    }
    s.clear();
}

fn vault_path() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .context("LOCALAPPDATA is not set")?;
    Ok(base.join("RemoteControl").join("unlock-vault.json"))
}

fn b64_encode(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(A[((n >> 18) & 63) as usize] as char);
        out.push(A[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { A[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { A[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn b64_decode(s: &str) -> Result<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let raw = s.as_bytes();
    ensure!(raw.len() % 4 == 0, "invalid base64 length");
    let mut out = Vec::with_capacity(raw.len() / 4 * 3);
    for chunk in raw.chunks_exact(4) {
        let a = val(chunk[0]).context("invalid base64")? as u32;
        let b = val(chunk[1]).context("invalid base64")? as u32;
        let c = if chunk[2] == b'=' { 0 } else { val(chunk[2]).context("invalid base64")? as u32 };
        let d = if chunk[3] == b'=' { 0 } else { val(chunk[3]).context("invalid base64")? as u32 };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xFF) as u8);
        if chunk[2] != b'=' {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if chunk[3] != b'=' {
            out.push((n & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>> {
    let mut input = plain.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(input.len()).context("secret too large")?,
        pbData: input.as_mut_ptr(),
    };
    let mut entropy = ENTROPY.to_vec();
    let ent_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let res = unsafe {
        CryptProtectData(
            &in_blob,
            None,
            Some(&ent_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    for b in &mut input {
        unsafe { ptr::write_volatile(b, 0) };
    }
    res.context("CryptProtectData failed")?;
    let cipher = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let v = slice.to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(out_blob.pbData.cast())));
        v
    };
    Ok(cipher)
}

fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>> {
    let mut input = cipher.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(input.len()).context("ciphertext too large")?,
        pbData: input.as_mut_ptr(),
    };
    let mut entropy = ENTROPY.to_vec();
    let ent_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            Some(&ent_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .context("CryptUnprotectData failed")?;
        let slice = std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
        let plain = slice.to_vec();
        for b in slice.iter_mut() {
            ptr::write_volatile(b, 0);
        }
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(out_blob.pbData.cast())));
        Ok(plain)
    }
}

fn read_file(path: &Path) -> VaultFile {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_file(path: &Path, vault: &VaultFile) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_vec_pretty(vault)?;
    crate::store::write_atomic(path, &data)?;
    Ok(())
}

pub(crate) fn list_meta() -> BTreeMap<String, VaultMeta> {
    let Ok(path) = vault_path() else { return BTreeMap::new() };
    read_file(&path)
        .entries
        .into_iter()
        .map(|(k, v)| (k, VaultMeta { is_pin: v.is_pin, auto: v.auto }))
        .collect()
}

pub(crate) fn save(host_id: &str, secret: &str, is_pin: bool, auto: bool) -> Result<()> {
    let path = vault_path()?;
    save_at(&path, host_id, secret, is_pin, auto)
}

fn save_at(path: &Path, host_id: &str, secret: &str, is_pin: bool, auto: bool) -> Result<()> {
    ensure!(!host_id.trim().is_empty(), "empty host id");
    ensure!(!secret.is_empty() && secret.len() <= MAX_SECRET_BYTES, "invalid secret length");
    let ct = b64_encode(&dpapi_protect(secret.as_bytes())?);
    let mut vault = read_file(path);
    vault.entries.insert(host_id.to_owned(), Entry { is_pin, auto, ct });
    write_file(path, &vault)
}

pub(crate) fn decrypt(host_id: &str) -> Option<(String, VaultMeta)> {
    let path = vault_path().ok()?;
    decrypt_at(&path, host_id)
}

fn decrypt_at(path: &Path, host_id: &str) -> Option<(String, VaultMeta)> {
    let vault = read_file(path);
    let entry = vault.entries.get(host_id)?;
    let cipher = b64_decode(&entry.ct).ok()?;
    let mut plain = dpapi_unprotect(&cipher).ok()?;
    let secret = String::from_utf8(plain.clone()).ok()?;
    for b in &mut plain {
        unsafe { ptr::write_volatile(b, 0) };
    }
    Some((secret, VaultMeta { is_pin: entry.is_pin, auto: entry.auto }))
}

pub(crate) fn set_auto(host_id: &str, auto: bool) -> Result<()> {
    let path = vault_path()?;
    let mut vault = read_file(&path);
    if let Some(entry) = vault.entries.get_mut(host_id) {
        entry.auto = auto;
        write_file(&path, &vault)?;
    }
    Ok(())
}

pub(crate) fn remove(host_id: &str) -> Result<()> {
    let path = vault_path()?;
    let mut vault = read_file(&path);
    if vault.entries.remove(host_id).is_some() {
        write_file(&path, &vault)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_vault_roundtrip_and_wipe() {
        let dir = std::env::temp_dir().join(format!("rc-vault-{}", std::process::id()));
        let path = dir.join("unlock-vault.json");
        save_at(&path, "host-abc", "246810", true, true).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("246810"), "plaintext must never appear on disk");

        let (mut secret, meta) = decrypt_at(&path, "host-abc").unwrap();
        assert_eq!(secret, "246810");
        assert_eq!(meta, VaultMeta { is_pin: true, auto: true });
        wipe_string(&mut secret);
        assert!(secret.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}