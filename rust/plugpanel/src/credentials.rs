//! Resolve API keys from the sources a catalog lists.

use std::fs;
use std::time::Duration;

use serde_json::Value;

use crate::catalog::Catalog;
use crate::files::Object;
use crate::util::{expand, run, Env};
use crate::{bail, keystore, Result};

pub const OPENCODE_AUTH: &str = "~/.local/share/opencode/auth.json";
/// OpenCode 2.x keeps logins here (one active account per service).
pub const OPENCODE_ACCOUNTS: &str = "~/.local/share/opencode/account.json";

fn env_get<'a>(env: &'a Env, name: &str) -> Option<&'a str> {
    env.get(name).map(String::as_str).filter(|v| !v.is_empty())
}

/// A stored OpenCode credential (`{"type": "api", "key": ...}` or an oauth
/// entry). Reads auth.json (OpenCode 1.x) and then account.json (2.x), or
/// only `path`.
pub fn opencode_entry(service: &str, env: &Env, path: Option<&str>) -> Option<Object> {
    let candidates: Vec<String> = match path {
        Some(p) => vec![p.to_string()],
        None => vec![
            env_get(env, "OPENCODE_AUTH_FILE").unwrap_or(OPENCODE_AUTH).to_string(),
            env_get(env, "OPENCODE_ACCOUNTS_FILE").unwrap_or(OPENCODE_ACCOUNTS).to_string(),
        ],
    };
    for candidate in candidates {
        let file = expand(&candidate);
        if !file.is_file() {
            continue;
        }
        let Ok(text) = fs::read_to_string(&file) else { continue };
        let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) else { continue };
        let entry = if let Some(Value::Object(accounts)) = data.get("accounts") {
            let active = data.get("active").and_then(|a| a.get(service)).and_then(Value::as_str);
            active.and_then(|id| accounts.get(id)).and_then(|account| account.get("credential")).cloned()
        } else {
            data.get(service).cloned()
        };
        if let Some(Value::Object(entry)) = entry {
            return Some(entry);
        }
    }
    None
}

fn command_text(command: &Value) -> String {
    match command {
        Value::Array(items) => {
            items.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect::<Vec<_>>().join(" ")
        }
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub fn describe(source: &Object) -> String {
    if let Some(v) = source.get("env") {
        return format!("env {}", v.as_str().unwrap_or(""));
    }
    if let Some(v) = source.get("file") {
        return format!("file {}", v.as_str().unwrap_or(""));
    }
    if let Some(v) = source.get("command") {
        return format!("command {}", command_text(v));
    }
    if let Some(v) = source.get("opencode_auth") {
        return format!("opencode stored credential '{}'", v.as_str().unwrap_or(""));
    }
    format!("unknown source {}", Value::Object(source.clone()))
}

fn from_source(source: &Object, env: &Env) -> Result<Option<String>> {
    if let Some(name) = source.get("env") {
        return Ok(env_get(env, name.as_str().unwrap_or("")).map(String::from));
    }
    if let Some(file) = source.get("file") {
        let path = expand(file.as_str().unwrap_or(""));
        return Ok(fs::read_to_string(&path)
            .ok()
            .filter(|_| path.is_file())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty()));
    }
    if let Some(command) = source.get("command") {
        let argv: Vec<String> = match command {
            Value::String(s) => crate::sys::shell_argv(s),
            Value::Array(items) => items.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect(),
            _ => return Ok(None),
        };
        let output = run(&argv, None, None, Some(Duration::from_secs(30)));
        return Ok(output
            .filter(|o| o.success())
            .map(|o| o.stdout.trim().to_string())
            .filter(|s| !s.is_empty()));
    }
    if let Some(service) = source.get("opencode_auth") {
        let path = source.get("path").and_then(Value::as_str);
        let Some(entry) = opencode_entry(service.as_str().unwrap_or(""), env, path) else {
            return Ok(None);
        };
        let field = source.get("field").and_then(Value::as_str).unwrap_or("key");
        return Ok(entry.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from));
    }
    bail!("unknown credential source {}", Value::Object(source.clone()))
}

/// (key, sources tried). The key is `None` when nothing matched.
pub fn resolve(catalog: &Catalog, name: &str, env: &Env) -> Result<(Option<String>, Vec<String>)> {
    let Some(spec) = catalog.credentials().get(name).and_then(Value::as_object) else {
        bail!("unknown credential '{name}'");
    };
    // A key saved in plugpanel wins over every catalog source.
    let mut tried = vec![keystore::describe()];
    if let Some(saved) = keystore::get(name)? {
        return Ok((Some(saved), tried));
    }
    let sources = spec.get("sources").and_then(Value::as_array).cloned().unwrap_or_default();
    for source in sources.iter().filter_map(Value::as_object) {
        tried.push(describe(source));
        if let Some(value) = from_source(source, env)? {
            return Ok((Some(value), tried));
        }
    }
    Ok((None, tried))
}

pub fn require(catalog: &Catalog, name: &str, env: &Env) -> Result<String> {
    let (key, tried) = resolve(catalog, name, env)?;
    match key {
        Some(key) => Ok(key),
        None => {
            let place = if tried.is_empty() { "no sources configured".into() } else { tried.join("; ") };
            bail!("no key found for credential '{name}' (tried: {place})")
        }
    }
}
