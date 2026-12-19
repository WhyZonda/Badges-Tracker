//! Windows DPAPI wrapper for encrypting sensitive tokens at rest in state.json.
//! Values are stored with a `"dpapi:"` prefix followed by standard Base64.
//! Legacy plaintext values are transparently accepted on deserialize and
//! re-encrypted on the next save.

const PREFIX: &str = "dpapi:";

#[cfg(target_os = "windows")]
mod imp {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    use std::ptr;

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut core::ffi::c_void,
            p_prompt_struct: *mut core::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut core::ffi::c_void,
            p_prompt_struct: *mut core::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }

    pub fn protect(plain: &str) -> Result<String, String> {
        let mut input = plain.as_bytes().to_vec();
        let in_blob = DataBlob {
            cb_data: input.len() as u32,
            pb_data: input.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("CryptProtectData failed".into());
        }
        let slice = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let encoded = B64.encode(slice);
        unsafe {
            LocalFree(out_blob.pb_data as *mut core::ffi::c_void);
        }
        Ok(format!("{}{}", super::PREFIX, encoded))
    }

    pub fn unprotect(encoded: &str) -> Result<String, String> {
        let raw_b64 = encoded
            .strip_prefix(super::PREFIX)
            .ok_or_else(|| "missing dpapi prefix".to_string())?;
        let mut cipher = B64.decode(raw_b64).map_err(|e| e.to_string())?;
        let in_blob = DataBlob {
            cb_data: cipher.len() as u32,
            pb_data: cipher.as_mut_ptr(),
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("CryptUnprotectData failed".into());
        }
        let slice = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize) };
        let plain = std::str::from_utf8(slice).map(|s| s.to_string()).map_err(|e| e.to_string());
        unsafe {
            LocalFree(out_blob.pb_data as *mut core::ffi::c_void);
        }
        plain
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    pub fn protect(plain: &str) -> Result<String, String> {
        Ok(plain.to_string())
    }
    pub fn unprotect(encoded: &str) -> Result<String, String> {
        Ok(encoded.to_string())
    }
}

pub fn encrypt_token(plain: &str) -> Result<String, String> {
    if plain.is_empty() || plain.starts_with(PREFIX) {
        return Ok(plain.to_string());
    }
    imp::protect(plain)
}

pub fn decrypt_token(stored: &str) -> Option<String> {
    if stored.is_empty() {
        return None;
    }
    if stored.starts_with(PREFIX) {
        imp::unprotect(stored).ok()
    } else {
        // Legacy plaintext token from v2.0.0 or earlier — transparently migrated on next save
        Some(stored.to_string())
    }
}

pub mod opt_string {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(val: &Option<String>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match val {
            Some(s) if !s.is_empty() => match super::encrypt_token(s) {
                Ok(enc) => serializer.serialize_some(&enc),
                Err(e) => Err(serde::ser::Error::custom(format!("token encryption failed: {}", e))),
            },
            _ => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<String>::deserialize(deserializer)?;
        Ok(opt.and_then(|s| super::decrypt_token(&s)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Dummy {
        #[serde(default, with = "opt_string")]
        token: Option<String>,
    }

    #[test]
    fn dpapi_roundtrip_and_legacy_migration() {
        let secret = "oauth_test_token_1234567890";
        let d = Dummy { token: Some(secret.to_string()) };
        let json = serde_json::to_string(&d).unwrap();
        #[cfg(target_os = "windows")]
        {
            assert!(!json.contains(secret), "serialized json must not contain plaintext token");
            assert!(json.contains(PREFIX), "serialized json must contain dpapi prefix");
        }
        let back: Dummy = serde_json::from_str(&json).unwrap();
        assert_eq!(back, d);

        // Legacy plaintext migration
        let legacy_json = format!(r#"{{"token":"{}"}}"#, secret);
        let migrated: Dummy = serde_json::from_str(&legacy_json).unwrap();
        assert_eq!(migrated.token.as_deref(), Some(secret));
    }
}
