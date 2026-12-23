//! The API keys saved in the settings page, one per provider, kept in Windows Credential
//! Manager as generic credentials named "FerruLauncher/<provider> API key". In test mode they
//! are kept in memory only, so tests never read or change the real ones.

use crate::{answers::Provider, signal::lock};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};
use windows::{
    Win32::Security::Credentials::{
        CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
        CredWriteW,
    },
    core::{HSTRING, PWSTR},
};

/// Test mode's keys: each provider's as saved or removed, and the key every provider
/// starts with.
struct InMemory {
    initial: Option<String>,
    keys: HashMap<Provider, Option<String>>,
}

static IN_MEMORY: OnceLock<Mutex<InMemory>> = OnceLock::new();

/// Keeps keys in memory instead of Credential Manager (test mode), every provider
/// starting with `initial`. Call before anything reads them.
pub fn keep_in_memory_only(initial: Option<String>) {
    let _ = IN_MEMORY.set(Mutex::new(InMemory { initial, keys: HashMap::new() }));
}

fn credential_name(provider: Provider) -> String {
    format!("FerruLauncher/{} API key", provider.name())
}

pub fn read(provider: Provider) -> Option<String> {
    match IN_MEMORY.get() {
        Some(store) => {
            let store = lock(store);
            store.keys.get(&provider).cloned().unwrap_or_else(|| store.initial.clone())
        }
        None => read_credential(&credential_name(provider)),
    }
}

pub fn save(provider: Provider, key: &str) -> Result<(), String> {
    match IN_MEMORY.get() {
        Some(store) => {
            lock(store).keys.insert(provider, Some(key.to_string()));
            Ok(())
        }
        None => write_credential(&credential_name(provider), &format!("{} API", provider.name()), key),
    }
}

pub fn remove(provider: Provider) {
    match IN_MEMORY.get() {
        Some(store) => {
            lock(store).keys.insert(provider, None);
        }
        None => delete_credential(&credential_name(provider)),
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

fn write_credential(name: &str, user: &str, secret: &str) -> Result<(), String> {
    let (name, user) = (HSTRING::from(name), HSTRING::from(user));
    // CredWriteW reads these through mutable pointers without writing to them.
    let credential = CREDENTIALW {
        Flags: CRED_FLAGS(0),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(name.as_ptr().cast_mut()),
        CredentialBlobSize: secret.len() as u32,
        CredentialBlob: secret.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_ptr().cast_mut()),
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
        let name = "FerruLauncher (test run)/Throwaway";
        super::write_credential(name, "Test", "not-a-real-key").unwrap();
        assert_eq!(super::read_credential(name).as_deref(), Some("not-a-real-key"));
        super::delete_credential(name);
        assert_eq!(super::read_credential(name), None);
    }
}
