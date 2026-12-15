//! Xbox 360 keyvault, built into the program from `kv.bin` (in this folder).

static KV: &[u8] = include_bytes!("kv.bin");

pub fn exists() -> bool {
    true
}

/// The built-in keyvault. Errors if the embedded file isn't a valid keyvault.
pub fn load() -> Result<Option<Vec<u8>>, String> {
    crate::KeyVault::parse(KV).map_err(|e| format!("the built-in KV.bin is not a valid keyvault: {e}"))?;
    Ok(Some(KV.to_vec()))
}