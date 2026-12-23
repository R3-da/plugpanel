//! The provider catalog: built-in defaults with the user's file on top.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::files::{atomic_write, parse_toml_text, read_text, Object};
use crate::util::{config_dir, env_first, expand, path_str};
use crate::{bail, Error, Result, DEFAULT_CATALOG};

pub const SUBSCRIPTION_ALIASES: [&str; 2] = ["sub", "subscription"];

pub fn user_catalog_path() -> PathBuf {
    if let Some(explicit) = env_first(&["PLUGPANEL_CATALOG", "HBRIDGE_CATALOG"]) {
        return expand(explicit);
    }
    config_dir().join("catalog.toml")
}

/// Model choices made from `plugpanel model` or the routing page. Kept apart
/// from the user's catalog so a pick never rewrites (or reorders) a file the
/// user maintains by hand; merged after it, so it wins.
pub fn overrides_path() -> PathBuf {
    config_dir().join("models.toml")
}

/// Write or (with `None`) remove one link's model. Only that link's `model`
/// key is touched; everything else in the overrides file is preserved.
pub fn set_model_override(tool: &str, provider: &str, model: Option<&str>) -> Result<PathBuf> {
    let path = overrides_path();
    let mut root: toml::Table = if path.exists() {
        read_text(&path)?.parse().map_err(|e| Error(format!("invalid TOML in {}: {e}", path.display())))?
    } else {
        toml::Table::new()
    };
    match model {
        Some(model) => {
            let tools = table_mut(&mut root, "tools");
            let tool = table_mut(tools, tool);
            let providers = table_mut(tool, "providers");
            let spec = table_mut(providers, provider);
            spec.insert("model".into(), toml::Value::String(model.to_string()));
        }
        None => {
            let mut remove_tool = false;
            if let Some(tools) = root.get_mut("tools").and_then(toml::Value::as_table_mut) {
                if let Some(tool_spec) = tools.get_mut(tool).and_then(toml::Value::as_table_mut) {
                    if let Some(providers) =
                        tool_spec.get_mut("providers").and_then(toml::Value::as_table_mut)
                    {
                        if let Some(spec) = providers.get_mut(provider).and_then(toml::Value::as_table_mut) {
                            spec.remove("model");
                            if spec.is_empty() {
                                providers.remove(provider);
                            }
                        }
                        if providers.is_empty() {
                            tool_spec.remove("providers");
                        }
                    }
                    remove_tool = tool_spec.is_empty();
                }
                if remove_tool {
                    tools.remove(tool);
                }
            }
            let remove_tools =
                root.get("tools").and_then(toml::Value::as_table).is_some_and(toml::Table::is_empty);
            if remove_tools {
                root.remove("tools");
            }
        }
    }
    if root.is_empty() {
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|e| Error(format!("cannot remove {}: {e}", path.display())))?;
        }
        return Ok(path);
    }
    let text = toml::to_string_pretty(&root).map_err(|e| Error(format!("cannot encode overrides: {e}")))?;
    atomic_write(&path, &text)?;
    Ok(path)
}

fn table_mut<'a>(map: &'a mut toml::Table, key: &str) -> &'a mut toml::Table {
    let value = map.entry(key.to_string()).or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !value.is_table() {
        *value = toml::Value::Table(toml::Table::new());
    }
    value.as_table_mut().expect("just made a table")
}

/// Merge tables recursively; any non-table value in `overlay` replaces.
pub fn deep_merge(base: &Object, overlay: &Object) -> Object {
    let mut merged = base.clone();
    for (key, value) in overlay {
        match (value, merged.get(key)) {
            (Value::Object(over), Some(Value::Object(existing))) => {
                let combined = deep_merge(existing, over);
                merged.insert(key.clone(), Value::Object(combined));
            }
            _ => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    merged
}

#[derive(Debug, Clone)]
pub struct Catalog {
    pub data: Object,
    pub sources: Vec<String>,
    pub missing: Vec<String>,
}

static EMPTY: std::sync::OnceLock<Object> = std::sync::OnceLock::new();

fn empty() -> &'static Object {
    EMPTY.get_or_init(Object::new)
}

fn section<'a>(data: &'a Object, key: &str) -> &'a Object {
    data.get(key).and_then(Value::as_object).unwrap_or_else(|| empty())
}

impl Catalog {
    /// Built-in defaults, then the user catalog (and anything it includes).
    pub fn load(path: Option<&Path>) -> Result<Catalog> {
        let mut data = parse_toml_text(DEFAULT_CATALOG, "built-in catalog")?;
        let mut sources = vec!["built-in".to_string()];
        let mut missing = Vec::new();
        let path = path.map(Path::to_path_buf).unwrap_or_else(user_catalog_path);
        if path.exists() {
            data = load_file(&path, data, &mut sources, &mut missing, &mut HashSet::new())?;
        }
        // Model picks made from the CLI or the routing page win over both the
        // built-in catalog and the user's file.
        let overrides = overrides_path();
        if overrides.exists() {
            data = load_file(&overrides, data, &mut sources, &mut missing, &mut HashSet::new())?;
        }
        Ok(Catalog { data, sources, missing })
    }

    pub fn settings(&self) -> &Object {
        section(&self.data, "settings")
    }

    pub fn providers(&self) -> &Object {
        section(&self.data, "providers")
    }

    pub fn credentials(&self) -> &Object {
        section(&self.data, "credentials")
    }

    pub fn tools(&self) -> &Object {
        section(&self.data, "tools")
    }

    pub fn provider(&self, name: &str) -> &Object {
        section(self.providers(), name)
    }

    pub fn tool(&self, name: &str) -> Result<&Object> {
        match self.tools().get(name).and_then(Value::as_object) {
            Some(spec) => Ok(spec),
            None => {
                let mut known: Vec<&str> = self.tools().keys().map(String::as_str).collect();
                known.sort();
                let known = if known.is_empty() { "none".into() } else { known.join(", ") };
                bail!("unknown tool '{name}' (known: {known})")
            }
        }
    }

    pub fn tool_providers(&self, tool: &str) -> Result<&Object> {
        Ok(section(self.tool(tool)?, "providers"))
    }

    /// Map a typed provider name or alias to the tool's provider key.
    pub fn resolve_provider(&self, tool: &str, name: &str) -> Result<String> {
        let available = self.tool_providers(tool)?;
        let mut name = name.to_string();
        if SUBSCRIPTION_ALIASES.contains(&name.as_str()) {
            if let Some(sub) = self.tool(tool)?.get("subscription").and_then(Value::as_str) {
                if !sub.is_empty() {
                    name = sub.to_string();
                }
            }
        }
        if available.contains_key(&name) {
            return Ok(name);
        }
        for (provider, spec) in self.providers() {
            let aliases = spec.get("aliases").and_then(Value::as_array);
            let listed = aliases.is_some_and(|a| a.iter().any(|v| v.as_str() == Some(&name)));
            if listed && available.contains_key(provider) {
                return Ok(provider.clone());
            }
        }
        let mut known: Vec<&str> = available.keys().map(String::as_str).collect();
        known.sort();
        let known = if known.is_empty() { "none".into() } else { known.join(", ") };
        bail!("{tool}: unknown provider '{name}' (expected one of: {known})")
    }

    pub fn credential_for(&self, tool: &str, provider: &str) -> Option<String> {
        let spec = self.tool_providers(tool).ok()?.get(provider).and_then(Value::as_object);
        if let Some(spec) = spec {
            if let Some(value) = spec.get("credential") {
                return value.as_str().filter(|s| !s.is_empty()).map(String::from);
            }
        }
        self.provider(provider).get("credential").and_then(Value::as_str).map(String::from)
    }
}

/// Merge `path` into `data`: its includes first, then its own keys.
fn load_file(
    path: &Path,
    data: Object,
    sources: &mut Vec<String>,
    missing: &mut Vec<String>,
    seen: &mut HashSet<PathBuf>,
) -> Result<Object> {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !seen.insert(resolved) {
        bail!("catalog include cycle at {}", path.display());
    }
    let mut overlay = parse_toml_text(&read_text(path)?, &path_str(path))?;
    let includes = match overlay.shift_remove("include") {
        Some(Value::String(one)) => vec![one],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(String::from).collect(),
        _ => Vec::new(),
    };
    let mut data = data;
    for include in includes {
        let mut target = expand(&include);
        if !target.is_absolute() {
            target = path.parent().unwrap_or(Path::new(".")).join(target);
        }
        if target.exists() {
            data = load_file(&target, data, sources, missing, seen)?;
        } else {
            missing.push(path_str(&target));
        }
    }
    sources.push(path_str(path));
    Ok(deep_merge(&data, &overlay))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deep_merge_overrides_leaves_only() {
        let base = json!({"a": {"b": 1, "c": 2}, "d": [1]});
        let over = json!({"a": {"b": 9}, "d": [2]});
        let merged = deep_merge(base.as_object().unwrap(), over.as_object().unwrap());
        assert_eq!(Value::Object(merged), json!({"a": {"b": 9, "c": 2}, "d": [2]}));
    }

    #[test]
    fn built_in_catalog_resolves_aliases() {
        let catalog = Catalog::load(Some(Path::new("/nonexistent/catalog.toml"))).unwrap();
        assert_eq!(catalog.resolve_provider("claude", "sub").unwrap(), "anthropic");
        assert_eq!(catalog.resolve_provider("kilo", "or").unwrap(), "openrouter");
        assert_eq!(catalog.resolve_provider("opencode", "sub").unwrap(), "go");
        assert_eq!(catalog.resolve_provider("claude", "opencode-api").unwrap(), "api");
        assert_eq!(catalog.resolve_provider("codex", "zen").unwrap(), "api");
        assert_eq!(catalog.resolve_provider("pi", "console").unwrap(), "api");
        assert_eq!(catalog.resolve_provider("kilo", "opencode-console").unwrap(), "api");
        assert!(catalog.resolve_provider("codex", "anthropic").is_err());
        assert_eq!(catalog.credential_for("codex", "go").as_deref(), Some("opencode-go"));
        assert_eq!(catalog.credential_for("codex", "api").as_deref(), Some("opencode-api"));
        assert_eq!(catalog.credential_for("codex", "openai"), None);
    }
}
