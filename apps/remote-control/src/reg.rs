//! The Windows registry operations used by the desktop and its installer.

use std::io;
use windows::{
    Win32::{
        Foundation::{ERROR_BAD_FILE_TYPE, ERROR_INVALID_DATA, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            KEY_ALL_ACCESS, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_DWORD_BIG_ENDIAN, REG_EXPAND_SZ, REG_MULTI_SZ,
            REG_OPTION_NON_VOLATILE, REG_QWORD, REG_SZ, REG_VALUE_TYPE,
            RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
            RegSetValueExW,
        },
    },
    core::{HSTRING, PCWSTR},
};

pub(crate) use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS};

/// Owns a handle returned by open/create; the predefined roots are only borrowed.
pub(crate) struct Key(HKEY);

fn result(code: WIN32_ERROR) -> io::Result<()> {
    if code == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(code.0 as i32)) }
}

fn decode_dword(ty: REG_VALUE_TYPE, bytes: &[u8]) -> io::Result<u32> {
    if ty != REG_DWORD && ty != REG_DWORD_BIG_ENDIAN {
        return Err(io::Error::from_raw_os_error(ERROR_BAD_FILE_TYPE.0 as i32));
    }
    let bytes = bytes.try_into().map_err(|_| io::Error::from_raw_os_error(ERROR_INVALID_DATA.0 as i32))?;
    Ok(if ty == REG_DWORD { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) })
}

fn decode_text(ty: REG_VALUE_TYPE, bytes: &[u8]) -> io::Result<String> {
    if ty != REG_SZ && ty != REG_EXPAND_SZ && ty != REG_MULTI_SZ {
        return Err(io::Error::from_raw_os_error(ERROR_BAD_FILE_TYPE.0 as i32));
    }
    let words: Vec<_> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let text = String::from_utf16_lossy(&words);
    let text = text.trim_end_matches('\0');
    Ok(if ty == REG_MULTI_SZ { text.replace('\0', "\n") } else { text.to_owned() })
}

impl Key {
    pub(crate) fn open(root: HKEY, path: &str) -> io::Result<Self> {
        let mut key = HKEY::default();
        result(unsafe { RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_READ, &mut key) })?;
        Ok(Self(key))
    }

    pub(crate) fn open_write(root: HKEY, path: &str) -> io::Result<Self> {
        let mut key = HKEY::default();
        result(unsafe { RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_SET_VALUE, &mut key) })?;
        Ok(Self(key))
    }

    pub(crate) fn create(root: HKEY, path: &str) -> io::Result<Self> {
        let mut key = HKEY::default();
        result(unsafe {
            RegCreateKeyExW(
                root, &HSTRING::from(path), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS, None, &mut key, None,
            )
        })?;
        Ok(Self(key))
    }

    fn raw(&self, name: &str) -> io::Result<(REG_VALUE_TYPE, Vec<u8>)> {
        let name = HSTRING::from(name);
        let mut ty = REG_VALUE_TYPE::default();
        let mut bytes = vec![0; 2048];
        loop {
            let mut size = bytes.len() as u32;
            let status = unsafe {
                RegQueryValueExW(self.0, &name, None, Some(&mut ty), Some(bytes.as_mut_ptr()), Some(&mut size))
            };
            if status == ERROR_MORE_DATA {
                bytes.resize(size as usize, 0);
                continue;
            }
            result(status)?;
            if ty.0 > REG_QWORD.0 {
                return Err(io::Error::from_raw_os_error(ERROR_BAD_FILE_TYPE.0 as i32));
            }
            bytes.truncate(size as usize);
            return Ok((ty, bytes));
        }
    }

    pub(crate) fn value_exists(&self, name: &str) -> io::Result<()> {
        self.raw(name).map(|_| ())
    }

    pub(crate) fn dword(&self, name: &str) -> io::Result<u32> {
        let (ty, bytes) = self.raw(name)?;
        decode_dword(ty, &bytes)
    }

    pub(crate) fn text(&self, name: &str) -> io::Result<String> {
        let (ty, bytes) = self.raw(name)?;
        decode_text(ty, &bytes)
    }

    pub(crate) fn set_dword(&self, name: &str, value: u32) -> io::Result<()> {
        result(unsafe { RegSetValueExW(self.0, &HSTRING::from(name), None, REG_DWORD, Some(&value.to_le_bytes())) })
    }

    pub(crate) fn set_text(&self, name: &str, value: &str) -> io::Result<()> {
        let bytes: Vec<_> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        result(unsafe { RegSetValueExW(self.0, &HSTRING::from(name), None, REG_SZ, Some(&bytes)) })
    }

    pub(crate) fn delete_value(&self, name: &str) -> io::Result<()> {
        result(unsafe { RegDeleteValueW(self.0, &HSTRING::from(name)) })
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

pub(crate) fn delete_tree(root: HKEY, path: &str) -> io::Result<()> {
    result(unsafe { RegDeleteTreeW(root, &HSTRING::from(path)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dword_types_lengths_and_endianness() {
        assert_eq!(decode_dword(REG_DWORD, &[1, 2, 3, 4]).unwrap(), 0x0403_0201);
        assert_eq!(decode_dword(REG_DWORD_BIG_ENDIAN, &[1, 2, 3, 4]).unwrap(), 0x0102_0304);
        assert_eq!(decode_dword(REG_DWORD, &[1, 2, 3]).unwrap_err().raw_os_error(), Some(ERROR_INVALID_DATA.0 as i32));
        assert_eq!(decode_dword(REG_SZ, &[0; 4]).unwrap_err().raw_os_error(), Some(ERROR_BAD_FILE_TYPE.0 as i32));
    }

    #[test]
    fn text_types_preserve_winreg_decoding() {
        let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        assert_eq!(decode_text(REG_SZ, &utf16("字\0")).unwrap(), "字");
        assert_eq!(decode_text(REG_EXPAND_SZ, &utf16("%PATH%\0")).unwrap(), "%PATH%");
        assert_eq!(decode_text(REG_MULTI_SZ, &utf16("one\0two\0\0")).unwrap(), "one\ntwo");
        assert_eq!(decode_text(REG_DWORD, &[0; 4]).unwrap_err().raw_os_error(), Some(ERROR_BAD_FILE_TYPE.0 as i32));
    }
}
