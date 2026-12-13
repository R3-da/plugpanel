//! Keys saved by plugpanel itself (`plugpanel key set`, the routing page).
//!
//! A saved key wins over every source the catalog lists, so adding one in
//! plugpanel always takes effect and removing it falls back to the catalog.
//!
//! Storage: the macOS Keychain (`security`) or the Linux Secret Service
//! (`secret-tool`), service "plugpanel", account = credential name. Without
//! either, or with PLUGPANEL_KEYSTORE=file, a 0600 file per credential under
//! $XDG_CONFIG_HOME/plugpanel/keys/. Key values never appear in argv, logs,
//! errors or config files.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use crate::util::{argv, config_dir, env_first, run, which_any, Output};
use crate::{bail, Error, Result};

const SERVICE: &str = "plugpanel";
/// The service name used before the rename; keys saved then are still read
/// and removed, so an upgrade does not lose them.
const LEGACY_SERVICE: &str = "hbridge";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Keychain,
    SecretService,
    File,
}

pub fn backend() -> Backend {
    match env_first(&["PLUGPANEL_KEYSTORE", "HBRIDGE_KEYSTORE"]).as_deref() {
        Some("file") => return Backend::File,
        Some("keychain") => return Backend::Keychain,
        Some("secret-service") => return Backend::SecretService,
        _ => {}
    }
    if cfg!(target_os = "macos") && which_any("security").is_some() {
        return Backend::Keychain;
    }
    let dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok_and(|v| !v.is_empty());
    if which_any("secret-tool").is_some() && dbus {
        return Backend::SecretService;
    }
    Backend::File
}

pub fn describe() -> String {
    match backend() {
        Backend::Keychain => "plugpanel (macOS Keychain)".into(),
        Backend::SecretService => "plugpanel (Secret Service)".into(),
        Backend::File => format!("plugpanel ({})", dir().display()),
    }
}

fn dir() -> PathBuf {
    config_dir().join("keys")
}

/// `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`
fn check_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if first_ok && rest_ok && name.len() <= 64 {
        Ok(())
    } else {
        bail!("invalid credential name '{name}'")
    }
}

/// Printable ASCII without whitespace, quotes or backslashes, 8-4096 long:
/// every real API key fits, and the value can be passed to `security -i`
/// on stdin without escaping.
pub fn clean(key: &str) -> Result<String> {
    let key = key.trim();
    let allowed = |c: char| matches!(c as u32, 0x21 | 0x23..=0x26 | 0x28..=0x5b | 0x5d..=0x7e);
    if (8..=4096).contains(&key.len()) && key.chars().all(allowed) {
        Ok(key.to_string())
    } else {
        bail!("that doesn't look like an API key (expected 8+ printable characters, no spaces or quotes)")
    }
}

fn call(parts: &[&str], stdin: Option<&str>) -> Result<Output> {
    run(&argv(parts), stdin, None, Some(Duration::from_secs(30)))
        .ok_or_else(|| Error(format!("{} failed", parts[0])))
}

fn found(output: &Output) -> Option<String> {
    let value = output.stdout.trim();
    (output.success() && !value.is_empty()).then(|| value.to_string())
}

fn keychain_get(service: &str, name: &str) -> Result<Option<String>> {
    Ok(found(&call(&["security", "find-generic-password", "-s", service, "-a", name, "-w"], None)?))
}

fn secret_get(service: &str, name: &str) -> Result<Option<String>> {
    Ok(found(&call(&["secret-tool", "lookup", "service", service, "account", name], None)?))
}

pub fn get(name: &str) -> Result<Option<String>> {
    check_name(name)?;
    Ok(match backend() {
        Backend::Keychain => match keychain_get(SERVICE, name)? {
            Some(key) => Some(key),
            None => keychain_get(LEGACY_SERVICE, name)?,
        },
        Backend::SecretService => match secret_get(SERVICE, name)? {
            Some(key) => Some(key),
            None => secret_get(LEGACY_SERVICE, name)?,
        },
        Backend::File => {
            let path = dir().join(name);
            if path.is_file() {
                let text = fs::read_to_string(&path).unwrap_or_default();
                let text = text.trim();
                (!text.is_empty()).then(|| text.to_string())
            } else {
                None
            }
        }
    })
}

/// Save a key; returns where it went. Fails on a malformed key.
pub fn put(name: &str, key: &str) -> Result<String> {
    check_name(name)?;
    let key = clean(key)?;
    match backend() {
        Backend::Keychain => {
            // `security -i` reads the command from stdin, so the key never reaches argv.
            let command = format!(
                "add-generic-password -U -s {SERVICE} -a {name} -l \"plugpanel {name}\" -w \"{key}\"\n"
            );
            let output = call(&["security", "-i"], Some(&command))?;
            let text = format!("{}{}", output.stderr, output.stdout).to_lowercase();
            if !output.success() || text.contains("error") {
                bail!("could not save the key in the macOS Keychain");
            }
        }
        Backend::SecretService => {
            let label = format!("--label=plugpanel {name}");
            let output =
                call(&["secret-tool", "store", &label, "service", SERVICE, "account", name], Some(&key))?;
            if !output.success() {
                bail!("could not save the key in the Secret Service");
            }
        }
        Backend::File => {
            let directory = dir();
            let io = |e: std::io::Error| Error(format!("cannot save the key: {e}"));
            crate::sys::create_private_dir(&directory).map_err(io)?;
            crate::sys::write_private(&directory.join(name), format!("{key}\n").as_bytes()).map_err(io)?;
        }
    }
    Ok(describe())
}

/// Delete a saved key; returns whether one existed.
pub fn remove(name: &str) -> Result<bool> {
    check_name(name)?;
    Ok(match backend() {
        Backend::Keychain => {
            let removed =
                call(&["security", "delete-generic-password", "-s", SERVICE, "-a", name], None)?.success();
            removed
                || call(&["security", "delete-generic-password", "-s", LEGACY_SERVICE, "-a", name], None)?
                    .success()
        }
        Backend::SecretService => {
            let existed = get(name)?.is_some();
            call(&["secret-tool", "clear", "service", SERVICE, "account", name], None)?;
            call(&["secret-tool", "clear", "service", LEGACY_SERVICE, "account", name], None)?;
            existed
        }
        Backend::File => {
            let path = dir().join(name);
            path.is_file() && fs::remove_file(&path).is_ok()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_validated_without_echo() {
        assert_eq!(clean("  sk-or-12345678\n").unwrap(), "sk-or-12345678");
        for bad in ["", "short", "has space in it", "quo\"te-key-123", "back\\slash-key"] {
            let error = clean(bad).unwrap_err().0;
            assert!(bad.trim().is_empty() || !error.contains(bad));
        }
        assert!(check_name("opencode-go").is_ok());
        assert!(check_name("../x").is_err());
    }
}
