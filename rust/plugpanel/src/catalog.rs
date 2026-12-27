//! The provider catalog: built-in defaults with the user's file on top.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::files::{atomic_write, parse_toml_text, read_text, Object};
use crate::util::{config_dir, env_first, expand, path_str};
use crate::{bail, Error, Result, DEFAULT_CATALOG};

pub const SUBSCRIPTION_ALIASES: [&str; 2] = ["sub", "subscription"];
pub const EFFORT_LEVELS: [&str; 4] = ["low", "medium", "high", "xhigh"];

pub fn is_valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else { return false };
    first.is_ascii_lowercase()
        || first.is_ascii_digit()
            && id.len() <= 40
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

pub fn effort_of(spec: &Object) -> Option<String> {
    spec.get("effort")
        .or_else(|| spec.get("reasoning_effort"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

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
    set_link_override(tool, provider, "model", model)
}

/// Write or (with `None`) remove one link's reasoning effort.
pub fn set_effort_override(tool: &str, provider: &str, effort: Option<&str>) -> Result<PathBuf> {
    if let Some(level) = effort {
        if !EFFORT_LEVELS.contains(&level) {
            bail!("invalid effort '{level}' (expected one of: {})", EFFORT_LEVELS.join(", "));
        }
    }
    set_link_override(tool, provider, "effort", effort)
}

fn set_link_override(tool: &str, provider: &str, key: &str, value: Option<&str>) -> Result<PathBuf> {
    let path = overrides_path();
    let mut root: toml::Table = if path.exists() {
        read_text(&path)?.parse().map_err(|e| Error(format!("invalid TOML in {}: {e}", path.display())))?
    } else {
        toml::Table::new()
    };
    match value {
        Some(value) => {
            let tools = table_mut(&mut root, "tools");
            let tool = table_mut(tools, tool);
            let providers = table_mut(tool, "providers");
            let spec = table_mut(providers, provider);
            spec.insert(key.into(), toml::Value::String(value.to_string()));
        }
        None => {
            let mut remove_tool = false;
            if let Some(tools) = root.get_mut("tools").and_then(toml::Value::as_table_mut) {
                if let Some(tool_spec) = tools.get_mut(tool).and_then(toml::Value::as_table_mut) {
                    if let Some(providers) =
                        tool_spec.get_mut("providers").and_then(toml::Value::as_table_mut)
                    {
                        if let Some(spec) = providers.get_mut(provider).and_then(toml::Value::as_table_mut) {
                            spec.remove(key);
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

fn read_user_toml(path: &Path) -> Result<toml::Table> {
    if path.exists() {
        read_text(path)?.parse().map_err(|e| Error(format!("invalid TOML in {}: {e}", path.display())))
    } else {
        Ok(toml::Table::new())
    }
}

fn write_user_toml(path: &Path, root: &toml::Table) -> Result<()> {
    let text = toml::to_string_pretty(root).map_err(|e| Error(format!("cannot encode catalog: {e}")))?;
    atomic_write(path, &text)
}

fn string_list_mut(settings: &mut toml::Table, key: &str) -> Vec<String> {
    settings
        .get(key)
        .and_then(toml::Value::as_array)
        .map(|items| items.iter().filter_map(toml::Value::as_str).map(String::from).collect())
        .unwrap_or_default()
}

fn set_string_list(settings: &mut toml::Table, key: &str, items: Vec<String>) {
    if items.is_empty() {
        settings.remove(key);
    } else {
        settings.insert(key.into(), toml::Value::Array(items.into_iter().map(toml::Value::String).collect()));
    }
}

pub struct NewProvider<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub description: &'a str,
    pub base_url: &'a str,
    pub anthropic_base_url: Option<&'a str>,
    pub env_var: &'a str,
    pub models_url: &'a str,
    pub models_auth: &'a str,
    pub default_model: &'a str,
    pub tools: &'a [String],
}

pub fn add_provider(catalog_path: Option<&Path>, new: &NewProvider) -> Result<PathBuf> {
    let id = new.id.trim();
    if id.is_empty()
        || !id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        bail!("provider id must use lowercase letters, digits, '-' or '_'");
    }
    let path = catalog_path.map(Path::to_path_buf).unwrap_or_else(user_catalog_path);
    let mut root = read_user_toml(&path)?;

    // Re-enable if previously disabled.
    if let Some(settings) = root.get_mut("settings").and_then(toml::Value::as_table_mut) {
        let mut disabled = string_list_mut(settings, "disabled_providers");
        disabled.retain(|entry| entry != id);
        set_string_list(settings, "disabled_providers", disabled);
    }

    let mut spec = toml::Table::new();
    let label = if new.label.trim().is_empty() { id } else { new.label.trim() };
    spec.insert("label".into(), toml::Value::String(label.into()));
    if !new.description.trim().is_empty() {
        spec.insert("description".into(), toml::Value::String(new.description.trim().into()));
    }
    spec.insert("shim_names".into(), toml::Value::Array(vec![toml::Value::String(id.into())]));

    let env_var = new.env_var.trim();
    if !env_var.is_empty() {
        spec.insert("credential".into(), toml::Value::String(id.into()));
    }

    let base_url = new.base_url.trim().trim_end_matches('/');
    let models_url = if !new.models_url.trim().is_empty() {
        new.models_url.trim().to_string()
    } else if !base_url.is_empty() {
        format!("{base_url}/models")
    } else {
        String::new()
    };
    if !models_url.is_empty() {
        spec.insert("models_url".into(), toml::Value::String(models_url));
        let auth = if new.models_auth == "none" { "none" } else { "bearer" };
        spec.insert("models_auth".into(), toml::Value::String(auth.into()));
    }

    let default_model = new.default_model.trim();
    if !default_model.is_empty() {
        let mut model_row = toml::Table::new();
        model_row.insert("slug".into(), toml::Value::String(default_model.into()));
        model_row.insert("name".into(), toml::Value::String(default_model.into()));
        spec.insert("models".into(), toml::Value::Array(vec![toml::Value::Table(model_row)]));
    }

    let providers = table_mut(&mut root, "providers");
    providers.insert(id.into(), toml::Value::Table(spec));

    if !env_var.is_empty() {
        let creds = table_mut(&mut root, "credentials");
        let cred = table_mut(creds, id);
        let mut source = toml::Table::new();
        source.insert("env".into(), toml::Value::String(env_var.into()));
        cred.insert("sources".into(), toml::Value::Array(vec![toml::Value::Table(source)]));
    }

    let key_env = if !env_var.is_empty() { vec![toml::Value::String(env_var.into())] } else { Vec::new() };
    let anthropic_url = new.anthropic_base_url.map(str::trim).filter(|s| !s.is_empty());

    for tool_id in new.tools {
        let tool_id = tool_id.trim();
        match tool_id {
            "codex" if !base_url.is_empty() => {
                let link = table_mut(table_mut(table_mut(&mut root, "tools"), "codex"), "providers");
                let entry = table_mut(link, id);
                let model = if default_model.is_empty() { "default" } else { default_model };
                entry.insert("model".into(), toml::Value::String(model.into()));
                entry.insert("model_provider".into(), toml::Value::String(id.replace('-', "_")));
                let pt = table_mut(entry, "provider_table");
                pt.insert("name".into(), toml::Value::String(label.into()));
                pt.insert("base_url".into(), toml::Value::String(base_url.into()));
                pt.insert("wire_api".into(), toml::Value::String("responses".into()));
            }
            "opencode" | "kilo" if !base_url.is_empty() => {
                let link = table_mut(table_mut(table_mut(&mut root, "tools"), tool_id), "providers");
                let entry = table_mut(link, id);
                let model = if default_model.is_empty() { "default" } else { default_model };
                entry.insert("model".into(), toml::Value::String(format!("{id}/{model}")));
                entry.insert("model_id".into(), toml::Value::String(format!("{id}/{{slug}}")));
                if !key_env.is_empty() {
                    entry.insert("key_env".into(), toml::Value::Array(key_env.clone()));
                }
            }
            "pi" | "hermes" => {
                let link = table_mut(table_mut(table_mut(&mut root, "tools"), tool_id), "providers");
                let entry = table_mut(link, id);
                let model = if default_model.is_empty() { "default" } else { default_model };
                entry.insert("provider".into(), toml::Value::String(id.into()));
                entry.insert("model".into(), toml::Value::String(model.into()));
                if !key_env.is_empty() {
                    entry.insert("key_env".into(), toml::Value::Array(key_env.clone()));
                }
                if tool_id == "pi" {
                    entry.insert("api_key_flag".into(), toml::Value::Boolean(true));
                }
            }
            "copilot" if !base_url.is_empty() => {
                let link = table_mut(table_mut(table_mut(&mut root, "tools"), "copilot"), "providers");
                let entry = table_mut(link, id);
                let model = if default_model.is_empty() { "default" } else { default_model };
                entry.insert("model".into(), toml::Value::String(model.into()));
                let pe = table_mut(entry, "provider_entry");
                pe.insert("name".into(), toml::Value::String(id.into()));
                pe.insert("type".into(), toml::Value::String("openai".into()));
                pe.insert("baseUrl".into(), toml::Value::String(base_url.into()));
                pe.insert("wireApi".into(), toml::Value::String("completions".into()));
            }
            "claude" if anthropic_url.is_some() => {
                let url = anthropic_url.unwrap();
                let link = table_mut(table_mut(table_mut(&mut root, "tools"), "claude"), "providers");
                let entry = table_mut(link, id);
                let env_tbl = table_mut(entry, "env");
                env_tbl.insert("ANTHROPIC_BASE_URL".into(), toml::Value::String(url.into()));
                if !default_model.is_empty() {
                    env_tbl.insert(
                        "ANTHROPIC_DEFAULT_OPUS_MODEL".into(),
                        toml::Value::String(default_model.into()),
                    );
                    env_tbl.insert(
                        "ANTHROPIC_DEFAULT_SONNET_MODEL".into(),
                        toml::Value::String(default_model.into()),
                    );
                    env_tbl.insert(
                        "ANTHROPIC_DEFAULT_HAIKU_MODEL".into(),
                        toml::Value::String(default_model.into()),
                    );
                    env_tbl.insert(
                        "CLAUDE_CODE_SUBAGENT_MODEL".into(),
                        toml::Value::String(default_model.into()),
                    );
                }
                env_tbl
                    .insert("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS".into(), toml::Value::String("1".into()));
            }
            _ => {}
        }
    }

    write_user_toml(&path, &root)?;
    Ok(path)
}

pub fn remove_provider(catalog_path: Option<&Path>, id: &str) -> Result<PathBuf> {
    let builtin = parse_toml_text(DEFAULT_CATALOG, "built-in catalog")?;
    let is_builtin = builtin.get("providers").and_then(Value::as_object).is_some_and(|p| p.contains_key(id));
    let path = catalog_path.map(Path::to_path_buf).unwrap_or_else(user_catalog_path);
    let mut root = read_user_toml(&path)?;

    if let Some(providers) = root.get_mut("providers").and_then(toml::Value::as_table_mut) {
        providers.remove(id);
    }
    if let Some(creds) = root.get_mut("credentials").and_then(toml::Value::as_table_mut) {
        creds.remove(id);
    }
    if let Some(tools) = root.get_mut("tools").and_then(toml::Value::as_table_mut) {
        for (_, tool_val) in tools.iter_mut() {
            if let Some(tool_spec) = tool_val.as_table_mut() {
                if let Some(providers) = tool_spec.get_mut("providers").and_then(toml::Value::as_table_mut) {
                    providers.remove(id);
                }
            }
        }
    }
    if is_builtin {
        let settings = table_mut(&mut root, "settings");
        let mut disabled = string_list_mut(settings, "disabled_providers");
        if !disabled.iter().any(|p| p == id) {
            disabled.push(id.to_string());
        }
        set_string_list(settings, "disabled_providers", disabled);
    }
    write_user_toml(&path, &root)?;
    Ok(path)
}

pub fn restore_provider(catalog_path: Option<&Path>, id: &str) -> Result<PathBuf> {
    let path = catalog_path.map(Path::to_path_buf).unwrap_or_else(user_catalog_path);
    let mut root = read_user_toml(&path)?;
    if let Some(settings) = root.get_mut("settings").and_then(toml::Value::as_table_mut) {
        let mut disabled = string_list_mut(settings, "disabled_providers");
        disabled.retain(|p| p != id);
        set_string_list(settings, "disabled_providers", disabled);
    }
    write_user_toml(&path, &root)?;
    Ok(path)
}

pub fn add_tool(
    catalog_path: Option<&Path>,
    id: &str,
    label: Option<&str>,
    binary: Option<&str>,
) -> Result<PathBuf> {
    if !crate::tools::is_adapter(id) {
        bail!("unknown harness adapter '{id}'");
    }
    let path = catalog_path.map(Path::to_path_buf).unwrap_or_else(user_catalog_path);
    let mut root = read_user_toml(&path)?;

    if let Some(settings) = root.get_mut("settings").and_then(toml::Value::as_table_mut) {
        let mut disabled = string_list_mut(settings, "disabled_tools");
        disabled.retain(|t| t != id);
        set_string_list(settings, "disabled_tools", disabled);
    }
    if label.is_some_and(|s| !s.trim().is_empty()) || binary.is_some_and(|s| !s.trim().is_empty()) {
        let tools = table_mut(&mut root, "tools");
        let tool = table_mut(tools, id);
        if let Some(l) = label.map(str::trim).filter(|s| !s.is_empty()) {
            tool.insert("label".into(), toml::Value::String(l.into()));
        }
        if let Some(b) = binary.map(str::trim).filter(|s| !s.is_empty()) {
            tool.insert("binary".into(), toml::Value::String(b.into()));
        }
    }
    write_user_toml(&path, &root)?;
    Ok(path)
}

pub fn remove_tool(catalog_path: Option<&Path>, id: &str) -> Result<PathBuf> {
    if !crate::tools::is_adapter(id) {
        bail!("unknown harness adapter '{id}'");
    }
    let path = catalog_path.map(Path::to_path_buf).unwrap_or_else(user_catalog_path);
    let mut root = read_user_toml(&path)?;

    if let Some(tools) = root.get_mut("tools").and_then(toml::Value::as_table_mut) {
        tools.remove(id);
    }
    let settings = table_mut(&mut root, "settings");
    let mut disabled = string_list_mut(settings, "disabled_tools");
    if !disabled.iter().any(|t| t == id) {
        disabled.push(id.to_string());
    }
    set_string_list(settings, "disabled_tools", disabled);
    write_user_toml(&path, &root)?;
    Ok(path)
}

#[derive(Debug, Clone)]
pub struct Catalog {
    pub data: Object,
    pub sources: Vec<String>,
    pub missing: Vec<String>,
    pub builtin_providers: HashSet<String>,
    pub disabled_providers: Vec<String>,
    pub disabled_tools: Vec<String>,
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
        let builtin = parse_toml_text(DEFAULT_CATALOG, "built-in catalog")?;
        let builtin_providers: HashSet<String> = builtin
            .get("providers")
            .and_then(Value::as_object)
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default();
        let mut data = builtin;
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
        let disabled_providers: Vec<String> = data
            .get("settings")
            .and_then(Value::as_object)
            .and_then(|s| s.get("disabled_providers"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            .unwrap_or_default();
        let disabled_tools: Vec<String> = data
            .get("settings")
            .and_then(Value::as_object)
            .and_then(|s| s.get("disabled_tools"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            .unwrap_or_default();
        if !disabled_providers.is_empty() {
            if let Some(providers) = data.get_mut("providers").and_then(Value::as_object_mut) {
                for id in &disabled_providers {
                    providers.shift_remove(id);
                }
            }
            if let Some(tools) = data.get_mut("tools").and_then(Value::as_object_mut) {
                for tool_spec in tools.values_mut().filter_map(Value::as_object_mut) {
                    if let Some(providers) = tool_spec.get_mut("providers").and_then(Value::as_object_mut) {
                        for id in &disabled_providers {
                            providers.shift_remove(id);
                        }
                    }
                }
            }
        }
        if !disabled_tools.is_empty() {
            if let Some(tools) = data.get_mut("tools").and_then(Value::as_object_mut) {
                for id in &disabled_tools {
                    tools.shift_remove(id);
                }
            }
        }
        Ok(Catalog { data, sources, missing, builtin_providers, disabled_providers, disabled_tools })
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
