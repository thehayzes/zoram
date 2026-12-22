use anyhow::{Context, Result};
use uuid::Uuid;

#[cfg(not(target_os = "android"))]
fn entry(scope: &str, id: Uuid) -> Result<keyring::Entry> {
    keyring::Entry::new(&format!("com.thehayzes.zoram.{scope}"), &id.to_string())
        .context("open OS credential store")
}

#[cfg(not(target_os = "android"))]
pub(crate) fn read(scope: &str, id: Uuid) -> Result<Vec<u8>> {
    Ok(entry(scope, id)?
        .get_password()
        .context("read credentials")?
        .into_bytes())
}

#[cfg(not(target_os = "android"))]
pub(crate) fn write(scope: &str, id: Uuid, value: &[u8]) -> Result<()> {
    let value = std::str::from_utf8(value).context("credentials are not UTF-8")?;
    entry(scope, id)?
        .set_password(value)
        .context("store credentials")
}

#[cfg(not(target_os = "android"))]
pub(crate) fn remove(scope: &str, id: Uuid) -> Result<()> {
    match entry(scope, id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("remove credentials"),
    }
}

#[cfg(target_os = "android")]
fn path(scope: &str, id: Uuid) -> Result<std::path::PathBuf> {
    Ok(crate::android::data_dir()
        .context("Android data directory is not initialized")?
        .join(format!("{scope}-secrets"))
        .join(format!("{id}.bin")))
}

#[cfg(target_os = "android")]
pub(crate) fn read(scope: &str, id: Uuid) -> Result<Vec<u8>> {
    let encrypted = std::fs::read(path(scope, id)?).context("read encrypted credentials")?;
    crate::android::decrypt(&format!("{scope}:{id}"), &encrypted).context("decrypt credentials")
}

#[cfg(target_os = "android")]
pub(crate) fn write(scope: &str, id: Uuid, value: &[u8]) -> Result<()> {
    use std::io::Write;
    let encrypted =
        crate::android::encrypt(&format!("{scope}:{id}"), value).context("encrypt credentials")?;
    let path = path(scope, id)?;
    std::fs::create_dir_all(path.parent().context("invalid credential path")?)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(error) = file.write_all(&encrypted).and_then(|_| file.flush()) {
        drop(file);
        if let Err(cleanup) = std::fs::remove_file(&path) {
            tracing::warn!(%cleanup, "could not remove incomplete encrypted credentials");
        }
        return Err(error).context("write encrypted credentials");
    }
    Ok(())
}

#[cfg(target_os = "android")]
pub(crate) fn remove(scope: &str, id: Uuid) -> Result<()> {
    match std::fs::remove_file(path(scope, id)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("remove encrypted credentials"),
    }
}
