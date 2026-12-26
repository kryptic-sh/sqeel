//! The OS keyring that saved connection passwords go to.

use std::sync::Arc;

use sqeel_core::config::{
    keyring_call,
    set_keyring_unavailable,
};

/// Register this OS's keyring as the default store. Where it cannot be opened
/// (a Linux session without a Secret Service, say) none is registered, and
/// every later keyring failure says why.
pub(crate) fn register() {
    match keyring_call(native_store) {
        Ok(store) => keyring_core::set_default_store(store),
        Err(e) => set_keyring_unavailable(e.to_string()),
    }
}

/// Secret Service (GNOME Keyring, KWallet and others), over D-Bus.
#[cfg(target_os = "linux")]
fn native_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    Ok(zbus_secret_service_keyring_store::Store::new()?)
}

/// The login keychain.
#[cfg(target_os = "macos")]
fn native_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    Ok(apple_native_keyring_store::keychain::Store::new()?)
}

/// Credential Manager.
#[cfg(target_os = "windows")]
fn native_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    Ok(windows_native_keyring_store::Store::new()?)
}

/// No store is wired up for other systems.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn native_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    Err(keyring_core::Error::NoDefaultStore)
}
