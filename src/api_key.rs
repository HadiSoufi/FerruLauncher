//! The Anthropic API key the user saved in the settings page, kept in Windows Credential
//! Manager as a generic credential. In test mode it is kept in memory only, so tests
//! never read or change the real one.

use crate::signal::lock;
use std::sync::{Mutex, OnceLock};
use windows::{
    Win32::Security::Credentials::{
        CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
        CredWriteW,
    },
    core::{HSTRING, PWSTR, w},
};

/// The credential's name, as Credential Manager lists it.
const CREDENTIAL_NAME: &str = "Launcher/Anthropic API key";

/// The key in test mode, which never touches Credential Manager.
static IN_MEMORY_KEY: OnceLock<Mutex<Option<String>>> = OnceLock::new();

/// Keeps the key in memory instead of Credential Manager (test mode), starting with
/// `initial`. Call before anything reads it.
pub fn keep_in_memory_only(initial: Option<String>) {
    let _ = IN_MEMORY_KEY.set(Mutex::new(initial));
}

pub fn read() -> Option<String> {
    match IN_MEMORY_KEY.get() {
        Some(key) => lock(key).clone(),
        None => read_credential(CREDENTIAL_NAME),
    }
}

pub fn save(key: &str) -> Result<(), String> {
    match IN_MEMORY_KEY.get() {
        Some(stored) => {
            *lock(stored) = Some(key.to_string());
            Ok(())
        }
        None => write_credential(CREDENTIAL_NAME, key),
    }
}

pub fn remove() {
    match IN_MEMORY_KEY.get() {
        Some(stored) => *lock(stored) = None,
        None => delete_credential(CREDENTIAL_NAME),
    }
}

fn read_credential(name: &str) -> Option<String> {
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        CredReadW(&HSTRING::from(name), CRED_TYPE_GENERIC, None, &mut credential).ok()?;
        let c = &*credential;
        let blob = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        let key = String::from_utf8(blob.to_vec()).ok();
        CredFree(credential as *const _);
        key.filter(|k| !k.is_empty())
    }
}

fn write_credential(name: &str, secret: &str) -> Result<(), String> {
    let name = HSTRING::from(name);
    // CredWriteW reads these through mutable pointers without writing to them.
    let credential = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(name.as_ptr().cast_mut()),
        CredentialBlobSize: secret.len() as u32,
        CredentialBlob: secret.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(w!("Anthropic API").0.cast_mut()),
        ..Default::default()
    };
    unsafe { CredWriteW(&credential, 0) }.map_err(|e| format!("Couldn't save the key in Credential Manager: {}", e.message()))
}

fn delete_credential(name: &str) {
    unsafe {
        let _ = CredDeleteW(&HSTRING::from(name), CRED_TYPE_GENERIC, None);
    }
}

#[cfg(test)]
mod tests {
    /// Writes, reads back and deletes a throwaway credential in the real Credential
    /// Manager. Ignored by default because it touches the user's credential store:
    /// `cargo test -- --ignored credential_round_trip`.
    #[test]
    #[ignore]
    fn credential_round_trip() {
        let name = "Launcher (test run)/Throwaway";
        super::write_credential(name, "not-a-real-key").unwrap();
        assert_eq!(super::read_credential(name).as_deref(), Some("not-a-real-key"));
        super::delete_credential(name);
        assert_eq!(super::read_credential(name), None);
    }
}
