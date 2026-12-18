//! The Anthropic API key the user saved in the settings page, kept in Windows Credential
//! Manager as a generic credential. In test mode it is kept in memory only, so tests
//! never read or change the real one.

use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::Security::Credentials::{
        CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
        CredWriteW,
    },
    core::{PCWSTR, PWSTR},
};

/// The credential's name, as Credential Manager lists it.
const CREDENTIAL_NAME: &str = "Launcher/Anthropic API key";

static IN_MEMORY_ONLY: AtomicBool = AtomicBool::new(false);
static IN_MEMORY_KEY: Mutex<Option<String>> = Mutex::new(None);

/// Keeps the key in memory instead of Credential Manager (test mode), starting with
/// `initial`. Call before anything reads it.
pub fn keep_in_memory_only(initial: Option<String>) {
    IN_MEMORY_ONLY.store(true, Ordering::Relaxed);
    if let Ok(mut key) = IN_MEMORY_KEY.lock() {
        *key = initial;
    }
}

fn in_memory_only() -> bool {
    IN_MEMORY_ONLY.load(Ordering::Relaxed)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn read() -> Option<String> {
    if in_memory_only() {
        return IN_MEMORY_KEY.lock().ok()?.clone();
    }
    read_credential(CREDENTIAL_NAME)
}

pub fn save(key: &str) -> Result<(), String> {
    if in_memory_only() {
        *IN_MEMORY_KEY.lock().map_err(|e| e.to_string())? = Some(key.to_string());
        return Ok(());
    }
    write_credential(CREDENTIAL_NAME, key)
}

pub fn remove() {
    if in_memory_only() {
        if let Ok(mut key) = IN_MEMORY_KEY.lock() {
            *key = None;
        }
        return;
    }
    delete_credential(CREDENTIAL_NAME);
}

fn read_credential(name: &str) -> Option<String> {
    let name = wide(name);
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        CredReadW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None, &mut credential).ok()?;
        let c = &*credential;
        let blob = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        let key = String::from_utf8(blob.to_vec()).ok();
        CredFree(credential as *const _);
        key.filter(|k| !k.is_empty())
    }
}

fn write_credential(name: &str, secret: &str) -> Result<(), String> {
    let mut name = wide(name);
    let mut user = wide("Anthropic API");
    let mut blob = secret.as_bytes().to_vec();
    let credential = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(name.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };
    unsafe { CredWriteW(&credential, 0) }.map_err(|e| format!("Couldn't save the key in Credential Manager: {}", e.message()))
}

fn delete_credential(name: &str) {
    let name = wide(name);
    unsafe {
        let _ = CredDeleteW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None);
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
