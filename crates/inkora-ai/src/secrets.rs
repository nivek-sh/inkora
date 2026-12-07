//! API keys in the operating system's credential store (Windows Credential
//! Manager), never in the database.

const SERVICE: &str = "inkora";

fn entry(provider_id: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, provider_id).ok()
}

/// The stored key for a provider, if any.
pub fn api_key(provider_id: &str) -> Option<String> {
    entry(provider_id)?
        .get_password()
        .ok()
        .filter(|k| !k.trim().is_empty())
}

pub fn set_api_key(provider_id: &str, key: &str) -> Result<(), String> {
    let entry = entry(provider_id).ok_or("no se pudo abrir el almacén de credenciales")?;
    if key.trim().is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    } else {
        entry.set_password(key.trim()).map_err(|e| e.to_string())
    }
}

pub fn has_api_key(provider_id: &str) -> bool {
    api_key(provider_id).is_some()
}
