//! One adapter per harness: where its config lives, how to switch it, how to
//! launch it.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::catalog::Catalog;
use crate::credentials;
use crate::files::{
    atomic_write, codex_lines, get_top_level, jsonc_has_comments, parse_toml, read_json, remove_top_level,
    set_top_level, to_json_indent, toml_table, toml_value, value_text, write_json, Object,
};
use crate::util::{
    expand, home_dir, is_shim, path_str, process_env, run, shell_join, shell_quote, shell_split, url_quote,
    which, which_any, Env,
};
use crate::{bail, Error, Result};

pub const NOT_CONFIGURED: &str = "not configured";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Claude,
    Codex,
    OpenCode,
    Kilo,
    Pi,
    Hermes,
    Copilot,
    Antigravity,
}

/// Every adapter, in display order.
pub const ADAPTERS: [(&str, Kind); 8] = [
    ("claude", Kind::Claude),
    ("codex", Kind::Codex),
    ("opencode", Kind::OpenCode),
    ("kilo", Kind::Kilo),
    ("pi", Kind::Pi),
    ("hermes", Kind::Hermes),
    ("copilot", Kind::Copilot),
    ("antigravity", Kind::Antigravity),
];

pub const TOOL_ALIASES: [(&str, &str); 11] = [
    ("cc", "claude"),
    ("claude-code", "claude"),
    ("cx", "codex"),
    ("oc", "opencode"),
    ("k", "kilo"),
    ("kilocode", "kilo"),
    ("h", "hermes"),
    ("cp", "copilot"),
    ("gh-copilot", "copilot"),
    ("github-copilot", "copilot"),
    ("agy", "antigravity"),
];

pub fn canonical_name(name: &str) -> &str {
    TOOL_ALIASES.iter().find(|(alias, _)| *alias == name).map(|(_, n)| *n).unwrap_or(name)
}

pub fn is_adapter(name: &str) -> bool {
    ADAPTERS.iter().any(|(n, _)| *n == name)
}

pub fn get<'a>(catalog: &'a Catalog, name: &str) -> Result<Tool<'a>> {
    let name = canonical_name(name);
    let Some((name, kind)) = ADAPTERS.iter().find(|(n, _)| *n == name).copied() else {
        let mut known: Vec<&str> = ADAPTERS.iter().map(|(n, _)| *n).collect();
        known.sort();
        bail!("unknown tool '{name}' (supported: {})", known.join(", "));
    };
    let spec = catalog.tool(name)?;
    Ok(Tool { kind, name, catalog, spec })
}

pub fn configured(catalog: &Catalog) -> Vec<&'static str> {
    ADAPTERS.iter().map(|(n, _)| *n).filter(|n| catalog.tools().contains_key(*n)).collect()
}

/// A model a provider serves, already rendered for one harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
}

/// The models one link (harness × provider) can be pointed at: the
/// provider's catalog list, rendered through the harness's `model_id`
/// template so every harness gets the spelling it expects. Empty when the
/// provider's list is not known.
/// A provider model id as one harness spells it (`opencode-go/<slug>`).
pub fn render_model_id(catalog: &Catalog, tool: &str, provider: &str, slug: &str) -> String {
    let template = catalog
        .tool_providers(tool)
        .ok()
        .and_then(|providers| providers.get(provider))
        .and_then(|spec| spec.get("model_id"))
        .and_then(Value::as_str)
        .unwrap_or("{slug}");
    template.replace("{slug}", slug).replace("{provider}", provider)
}

/// Antigravity's picker list for a bridged provider: the catalog's models
/// plus the configured default if it is not among them. The ACP proxy and the
/// bridge both use this list so carrier indices agree.
pub fn antigravity_bridge_choices(catalog: &Catalog, provider: &str) -> Vec<ModelOption> {
    let mut options = model_options(catalog, "antigravity", provider);
    if let Some(default) = antigravity_bridge_default(catalog, provider) {
        if !options.iter().any(|option| option.id == default) {
            options.insert(0, ModelOption { id: default.clone(), label: default });
        }
    }
    options
}

pub fn antigravity_bridge_default(catalog: &Catalog, provider: &str) -> Option<String> {
    let providers = catalog.tool_providers("antigravity").ok()?;
    let model = providers.get(provider).and_then(|spec| spec.get("model")).and_then(Value::as_str)?;
    (!model.is_empty()).then(|| model.to_string())
}

pub fn model_options(catalog: &Catalog, tool: &str, provider: &str) -> Vec<ModelOption> {
    let link = catalog.tool_providers(tool).ok().and_then(|providers| providers.get(provider));
    let template = link.and_then(|spec| spec.get("model_id")).and_then(Value::as_str).unwrap_or("{slug}");
    let mut options: Vec<ModelOption> = Vec::new();
    // The link's own curated list first: it is already in the harness's
    // spelling (Codex's model-picker list, for example), so it may hold
    // entries the provider list does not.
    if let Some(models) = link.and_then(|spec| spec.get("models")).and_then(Value::as_array) {
        for entry in models {
            push_option(&mut options, entry, None, provider);
        }
    }
    if let Some(models) = catalog.provider(provider).get("models").and_then(Value::as_array) {
        for entry in models {
            push_option(&mut options, entry, Some(template), provider);
        }
    }
    options
}

fn push_option(options: &mut Vec<ModelOption>, entry: &Value, template: Option<&str>, provider: &str) {
    let (slug, label) = match entry {
        Value::String(slug) => (slug.clone(), slug.clone()),
        Value::Object(spec) => {
            let Some(slug) = str_of(spec, "slug") else { return };
            (slug.to_string(), str_of(spec, "name").unwrap_or(slug).to_string())
        }
        _ => return,
    };
    let id = match template {
        Some(template) => template.replace("{slug}", &slug).replace("{provider}", provider),
        None => slug,
    };
    if !options.iter().any(|option| option.id == id) {
        options.push(ModelOption { id, label });
    }
}

/// How config files should invoke plugpanel (for `plugpanel key ...`).
pub fn self_command(catalog: &Catalog) -> Vec<String> {
    let mut command = match catalog.settings().get("self") {
        Some(Value::String(s)) if !s.is_empty() => shell_split(s),
        Some(Value::Array(items)) if !items.is_empty() => items.iter().map(value_text).collect(),
        _ => match which_any("plugpanel").filter(|found| !is_shim(Path::new(found))) {
            Some(found) => {
                let path = PathBuf::from(&found);
                let absolute = if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir().unwrap_or_default().join(path)
                };
                vec![path_str(&absolute)]
            }
            None => {
                vec![std::env::current_exe().map(|p| path_str(&p)).unwrap_or_else(|_| "plugpanel".into())]
            }
        },
    };
    // A catalog written before the rename says "hbridge". Map the bare
    // command, so config files get the name that is on PATH now.
    for word in command.iter_mut() {
        if word == "hbridge" {
            *word = "plugpanel".into();
        }
    }
    command
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Catalog provider key, or `None` when unrecognised.
    pub provider: Option<String>,
    /// Model or raw value, for display.
    pub detail: String,
}

impl Status {
    fn new(provider: Option<&str>, detail: impl Into<String>) -> Status {
        Status { provider: provider.map(String::from), detail: detail.into() }
    }
}

#[derive(Debug, Clone)]
pub struct Launch {
    pub argv: Vec<String>,
    pub env: Env,
    /// A loopback bridge runs in this process; exec would kill it, so the
    /// harness is spawned as a child and waited for instead.
    pub keep_alive: bool,
}

const CLAUDE_BASE_KEYS: [&str; 10] = [
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
];

/// Claude Code names one model once per tier. A provider's `model` (or a
/// model picked for that link) fills all of them, so a picked model really is
/// the model every tier gets.
const CLAUDE_MODEL_KEYS: [&str; 4] = [
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
];

// Codex: a provider's `models` list becomes a Codex model catalog file, which
// `model_catalog_json` in config.toml points at. The ChatGPT desktop app's
// model picker shows that catalog instead of OpenAI's own models, which
// another provider cannot serve. Only files named like this are plugpanel's.
const CATALOG_KEY: &str = "model_catalog_json";
const CATALOG_PREFIX: &str = "plugpanel-models-";
/// `model_catalog_json` files written before the rename are still ours, so a
/// switch replaces or removes them instead of leaving them behind.
const LEGACY_CATALOG_PREFIX: &str = "hbridge-models-";

fn xdg(name: &str, fallback: &str) -> PathBuf {
    let value = std::env::var(name).ok().filter(|v| !v.is_empty());
    expand(value.unwrap_or_else(|| fallback.to_string()))
}

fn env_dir(name: &str, fallback: &str) -> PathBuf {
    xdg(name, fallback)
}

fn str_of<'a>(map: &'a Object, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default()
}

fn object(value: Option<&Value>) -> Object {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
    }
}

pub struct Tool<'a> {
    pub kind: Kind,
    pub name: &'static str,
    pub catalog: &'a Catalog,
    pub spec: &'a Object,
}

impl<'a> Tool<'a> {
    pub fn label(&self) -> String {
        str_of(self.spec, "label").unwrap_or(self.name).to_string()
    }

    pub fn binary_name(&self) -> String {
        str_of(self.spec, "binary").filter(|b| !b.is_empty()).unwrap_or(self.name).to_string()
    }

    // -- subscription login -------------------------------------------------

    /// The harness's own subscription login command, if it has one.
    pub fn login_argv(&self) -> Option<Vec<String>> {
        let args = strings(self.spec.get("login"));
        if args.is_empty() {
            return None;
        }
        let binary = which(&self.binary_name(), &process_env())?;
        Some(std::iter::once(binary).chain(args).collect())
    }

    /// True/False from the harness's login status command; None if unknown.
    pub fn logged_in(&self) -> Option<bool> {
        let args = strings(self.spec.get("login_status"));
        if args.is_empty() {
            return None;
        }
        let binary = which(&self.binary_name(), &process_env())?;
        let argv: Vec<String> = std::iter::once(binary).chain(args).collect();
        let output = run(&argv, None, None, Some(Duration::from_secs(15)))?;
        let text = format!("{}{}", output.stdout, output.stderr);
        let text = text.trim();
        if text.starts_with('{') {
            if let Ok(Value::Object(data)) = serde_json::from_str::<Value>(text) {
                return Some(truthy(data.get("loggedIn")));
            }
        }
        Some(output.success() && !text.to_lowercase().contains("not logged in"))
    }

    // -- configuration ------------------------------------------------------

    pub fn default_config(&self) -> PathBuf {
        match self.kind {
            Kind::Claude => env_dir("CLAUDE_CONFIG_DIR", "~/.claude").join("settings.json"),
            Kind::Codex => env_dir("CODEX_HOME", "~/.codex").join("config.toml"),
            Kind::OpenCode | Kind::Kilo => {
                let directory = xdg("XDG_CONFIG_HOME", "~/.config").join(self.name);
                let names = self.config_names();
                names
                    .iter()
                    .map(|n| directory.join(n))
                    .find(|p| p.exists())
                    .unwrap_or_else(|| directory.join(names[0]))
            }
            Kind::Pi => env_dir("PI_CODING_AGENT_DIR", "~/.pi/agent").join("settings.json"),
            Kind::Hermes => env_dir("HERMES_HOME", "~/.hermes").join("config.yaml"),
            Kind::Copilot => self.copilot_home().join("settings.json"),
            Kind::Antigravity => expand("~/.gemini/antigravity-cli/settings.json"),
        }
    }

    pub fn config_path(&self) -> PathBuf {
        match str_of(self.spec, "config").filter(|c| !c.is_empty()) {
            Some(configured) => expand(configured),
            None => self.default_config(),
        }
    }

    /// The files this harness reads or plugpanel writes, for display.
    pub fn files(&self) -> Vec<(&'static str, PathBuf)> {
        let mut files = vec![("config", self.config_path())];
        match self.kind {
            Kind::OpenCode | Kind::Kilo => files.push(("model state", self.state_path())),
            Kind::Copilot => files.push(("BYOK providers", self.providers_path())),
            _ => {}
        }
        files
    }

    pub fn provider_spec(&self, provider: &str) -> Result<&'a Object> {
        self.catalog
            .tool_providers(self.name)?
            .get(provider)
            .and_then(Value::as_object)
            .ok_or_else(|| Error(format!("{}: unknown provider '{provider}'", self.name)))
    }

    pub fn resolve(&self, name: &str) -> Result<String> {
        self.catalog.resolve_provider(self.name, name)
    }

    pub fn binary(&self, env: &Env) -> Result<String> {
        let binary = self.binary_name();
        which(&binary, env).ok_or_else(|| Error(format!("{}: '{binary}' not found on PATH", self.name)))
    }

    pub fn credential_command(&self, provider: &str) -> Option<Vec<String>> {
        let credential = self.catalog.credential_for(self.name, provider)?;
        let mut command = self_command(self.catalog);
        command.push("key".into());
        command.push(credential);
        Some(command)
    }

    fn key(&self, provider: &str, env: &Env) -> Result<Option<String>> {
        match self.catalog.credential_for(self.name, provider) {
            Some(credential) => credentials::require(self.catalog, &credential, env).map(Some),
            None => Ok(None),
        }
    }

    fn match_status(&self, field: &str, value: &Value, detail: String) -> Result<Status> {
        for (name, spec) in self.catalog.tool_providers(self.name)? {
            if spec.get(field) == Some(value) {
                return Ok(Status { provider: Some(name.clone()), detail });
            }
        }
        Ok(Status { provider: None, detail })
    }

    // -- operations ---------------------------------------------------------

    /// Persistently select a provider; returns a one-line summary.
    pub fn set(&self, provider: &str) -> Result<String> {
        match self.kind {
            Kind::Claude => self.claude_set(provider),
            Kind::Codex => self.codex_set(provider),
            Kind::OpenCode | Kind::Kilo => self.opencode_set(provider),
            Kind::Pi => self.pi_set(provider),
            Kind::Hermes => self.hermes_set(provider),
            Kind::Copilot => self.copilot_set(provider),
            Kind::Antigravity => self.antigravity_set(provider),
        }
    }

    pub fn status(&self) -> Result<Status> {
        match self.kind {
            Kind::Claude => self.claude_status(),
            Kind::Codex => self.codex_status(),
            Kind::OpenCode | Kind::Kilo => self.opencode_status(),
            Kind::Pi => self.pi_status(),
            Kind::Hermes => self.hermes_status(),
            Kind::Copilot => self.copilot_status(),
            Kind::Antigravity => self.antigravity_status(),
        }
    }

    /// Extra CLI arguments for a one-shot launch with `provider`.
    fn launch_args(&self, provider: &str, env: &mut Env) -> Result<Vec<String>> {
        match self.kind {
            Kind::Claude => {
                let spec = self.provider_spec(provider)?;
                for (key, value) in object(spec.get("env")) {
                    env.insert(key, value_text(&value));
                }
                if let Some(model) = str_of(spec, "model").filter(|m| !m.is_empty()) {
                    for key in CLAUDE_MODEL_KEYS {
                        env.insert(key.into(), model.into());
                    }
                }
                self.claude_token(provider, env, true)?;
                Ok(Vec::new())
            }
            Kind::Codex => self.codex_launch_args(provider),
            Kind::OpenCode => self.opencode_launch_args(provider, env),
            Kind::Kilo => Ok(vec!["-m".into(), self.models(provider)?.0]),
            Kind::Pi => {
                let (target, model) = self.ids(provider)?;
                // --models is required: --api-key needs an explicit model scope.
                let mut args = vec![
                    "--provider".into(),
                    target.clone(),
                    "--models".into(),
                    format!("{target}/{model}"),
                    "--model".into(),
                    model,
                ];
                if truthy(self.provider_spec(provider)?.get("api_key_flag")) {
                    if let Some(key) = self.key(provider, env)? {
                        args.push("--api-key".into());
                        args.push(key);
                    }
                }
                Ok(args)
            }
            Kind::Hermes => {
                let (target, model) = self.ids(provider)?;
                Ok(vec!["--provider".into(), target, "-m".into(), model])
            }
            Kind::Copilot => self.copilot_launch_args(provider, env),
            Kind::Antigravity => self.antigravity_launch_args(provider, env),
        }
    }

    /// Build the argv/env to exec. `provider = None` keeps the configured one.
    pub fn launch(&self, provider: Option<&str>, args: &[String], env: Option<Env>) -> Result<Launch> {
        let mut env = env.unwrap_or_else(process_env);
        if self.kind == Kind::Claude {
            // A stray exported override would silently beat settings.json.
            for key in self.claude_managed_keys()? {
                env.remove(&key);
            }
        }
        for key in strings(self.spec.get("unset_env")) {
            env.remove(&key);
        }
        let Some(provider) = provider else {
            let current = self.status()?.provider;
            if let Some(current) = &current {
                for key in strings(self.provider_spec(current)?.get("unset_env")) {
                    env.remove(&key);
                }
            }
            if self.kind == Kind::Antigravity {
                // Antigravity's providers share GEMINI_API_KEY, so export only
                // the current one; the Go relay also needs its launch args.
                let mut extra = Vec::new();
                if let Some(current) = &current {
                    let spec = self.provider_spec(current)?;
                    self.export_keys(current, spec, &mut env, false)?;
                    extra = self.antigravity_launch_args(current, &mut env)?;
                }
                let keep_alive = current.as_deref().is_some_and(|provider| {
                    self.provider_spec(provider).ok().is_some_and(|spec| truthy(spec.get("go_bridge")))
                });
                let mut argv = vec![self.binary(&env)?];
                argv.extend(extra);
                argv.extend(args.iter().cloned());
                return Ok(Launch { argv, env, keep_alive });
            }
            // Export every key this tool can use, so switching models inside
            // the session (where the tool supports it) also works.
            for (name, spec) in self.catalog.tool_providers(self.name)? {
                if let Some(spec) = spec.as_object() {
                    self.export_keys(name, spec, &mut env, false)?;
                }
            }
            if self.kind == Kind::Claude {
                if let Some(current) = &current {
                    // settings.json already carries the base URL and models; add the token.
                    self.claude_token(current, &mut env, false)?;
                }
            }
            let mut argv = vec![self.binary(&env)?];
            argv.extend(args.iter().cloned());
            return Ok(Launch { argv, env, keep_alive: false });
        };
        let spec = self.provider_spec(provider)?;
        let keep_alive = truthy(spec.get("go_bridge"));
        for key in strings(spec.get("unset_env")) {
            env.remove(&key);
        }
        self.export_keys(provider, spec, &mut env, true)?;
        let extra = self.launch_args(provider, &mut env)?;
        let mut argv = vec![self.binary(&env)?];
        argv.extend(extra);
        argv.extend(args.iter().cloned());
        Ok(Launch { argv, env, keep_alive })
    }

    fn export_keys(&self, provider: &str, spec: &Object, env: &mut Env, required: bool) -> Result<()> {
        let names = strings(spec.get("key_env"));
        let Some(credential) = self.catalog.credential_for(self.name, provider) else { return Ok(()) };
        if names.is_empty() && !required {
            return Ok(());
        }
        let key = if required {
            credentials::require(self.catalog, &credential, env)?
        } else {
            match credentials::resolve(self.catalog, &credential, env)?.0 {
                Some(key) => key,
                None => return Ok(()),
            }
        };
        for name in names {
            env.insert(name, key.clone());
        }
        Ok(())
    }

    // -- Claude Code ----------------------------------------------------------

    fn claude_token_env(&self) -> String {
        str_of(self.spec, "token_env").filter(|t| !t.is_empty()).unwrap_or("ANTHROPIC_AUTH_TOKEN").to_string()
    }

    fn claude_managed_keys(&self) -> Result<Vec<String>> {
        let mut keys: Vec<String> = CLAUDE_BASE_KEYS.iter().map(|k| k.to_string()).collect();
        for spec in self.catalog.tool_providers(self.name)?.values() {
            keys.extend(object(spec.get("env")).keys().cloned());
        }
        keys.push(self.claude_token_env());
        keys.sort();
        keys.dedup();
        Ok(keys)
    }

    fn claude_set(&self, provider: &str) -> Result<String> {
        let path = self.config_path();
        let mut settings = read_json(&path, false)?;
        let managed = self.claude_managed_keys()?;
        let mut env: Object =
            object(settings.get("env")).into_iter().filter(|(k, _)| !managed.contains(k)).collect();
        let spec = self.provider_spec(provider)?;
        for (key, value) in object(spec.get("env")) {
            env.insert(key, Value::String(value_text(&value)));
        }
        if let Some(model) = str_of(spec, "model").filter(|m| !m.is_empty()) {
            for key in CLAUDE_MODEL_KEYS {
                env.insert(key.into(), Value::String(model.into()));
            }
        }
        if let Some(effort) = crate::catalog::effort_of(spec) {
            env.insert("CLAUDE_CODE_EFFORT_LEVEL".into(), Value::String(effort));
        } else {
            env.shift_remove("CLAUDE_CODE_EFFORT_LEVEL");
        }
        if env.is_empty() {
            settings.shift_remove("env");
        } else {
            settings.insert("env".into(), Value::Object(env));
        }
        // Surfaces that launch their own Claude binary (the VS Code extension,
        // desktop apps) never see the shell wrapper's token; apiKeyHelper
        // hands them the same key. Only the command is stored, never the key.
        let helper_is_ours = str_of(&settings, "apiKeyHelper").is_some_and(|h| h.contains("plugpanel"));
        if let Some(command) = self.credential_command(provider) {
            settings.insert("apiKeyHelper".into(), Value::String(shell_join(&command)));
        } else if helper_is_ours {
            settings.shift_remove("apiKeyHelper");
        }
        write_json(&path, &settings)?;
        Ok(format!("claude: {provider} ({})", path.display()))
    }

    fn claude_status(&self) -> Result<Status> {
        let env = object(read_json(&self.config_path(), false)?.get("env"));
        let text = |key: &str| env.get(key).map(value_text).unwrap_or_default();
        let base_url = text("ANTHROPIC_BASE_URL");
        let mut model = text("ANTHROPIC_DEFAULT_SONNET_MODEL");
        if model.is_empty() {
            model = text("ANTHROPIC_MODEL");
        }
        for (name, spec) in self.catalog.tool_providers(self.name)? {
            let wanted =
                object(spec.get("env")).get("ANTHROPIC_BASE_URL").map(value_text).unwrap_or_default();
            if wanted == base_url {
                let detail = if model.is_empty() { "default models".to_string() } else { model };
                return Ok(Status::new(Some(name), detail));
            }
        }
        Ok(Status::new(None, format!("base URL {base_url}")))
    }

    fn claude_token(&self, provider: &str, env: &mut Env, required: bool) -> Result<()> {
        let Some(credential) = self.catalog.credential_for(self.name, provider) else { return Ok(()) };
        let key = if required {
            credentials::require(self.catalog, &credential, env)?
        } else {
            match credentials::resolve(self.catalog, &credential, env)?.0 {
                Some(key) => key,
                None => return Ok(()),
            }
        };
        env.insert(self.claude_token_env(), key);
        Ok(())
    }

    // -- Codex ----------------------------------------------------------------

    fn codex_provider_table(&self, provider: &str) -> Result<(String, Option<Object>)> {
        let spec = self.provider_spec(provider)?;
        let (Some(model_provider), Some(_)) = (str_of(spec, "model_provider"), str_of(spec, "model")) else {
            bail!("codex: provider '{provider}' needs model and model_provider");
        };
        let table = object(spec.get("provider_table"));
        if table.is_empty() {
            return Ok((model_provider.to_string(), None));
        }
        let mut table = table;
        if let Some(command) = self.credential_command(provider) {
            if !table.contains_key("auth") && !table.contains_key("env_key") {
                table.insert("auth".into(), json!({"command": command[0], "args": command[1..]}));
            }
        }
        Ok((model_provider.to_string(), Some(table)))
    }

    /// The model catalog shipped with the installed Codex, or None.
    fn codex_bundled_catalog(&self) -> Option<Vec<Value>> {
        let binary = which(&self.binary_name(), &process_env())?;
        let argv = vec![binary, "debug".into(), "models".into(), "--bundled".into()];
        let output = run(&argv, None, None, Some(Duration::from_secs(30)))?;
        let data: Value = serde_json::from_str(&output.stdout).ok()?;
        let models = data.get("models")?.as_array()?.clone();
        (!models.is_empty()).then_some(models)
    }

    /// Catalog entries for the provider's `models`, shaped like the bundled
    /// ones: each entry copies a bundled one (`model_template`, default: the
    /// last model the picker lists) with its identity replaced, so it keeps
    /// working when Codex changes its required fields.
    fn codex_catalog_entries(&self, provider: &str, bundled: &[Value]) -> Result<Vec<Value>> {
        let spec = self.provider_spec(provider)?;
        let mut named: Vec<(String, String)> = Vec::new();
        for item in spec.get("models").and_then(Value::as_array).cloned().unwrap_or_default() {
            let (slug, name) = match &item {
                Value::String(s) => (s.clone(), s.clone()),
                Value::Object(o) => {
                    let slug = str_of(o, "slug").unwrap_or("").to_string();
                    let name = str_of(o, "name").map(String::from).unwrap_or_else(|| slug.clone());
                    (slug, name)
                }
                _ => continue,
            };
            if !named.iter().any(|(s, _)| *s == slug) {
                named.push((slug, name));
            }
        }
        let default = str_of(spec, "model").unwrap_or("").to_string();
        let default_name = named
            .iter()
            .find(|(s, _)| *s == default)
            .map(|(_, n)| n.clone())
            .unwrap_or_else(|| default.clone());
        let mut wanted = vec![(default.clone(), default_name)];
        wanted.extend(named.into_iter().filter(|(s, _)| *s != default));
        let template = str_of(spec, "model_template")
            .and_then(|t| bundled.iter().find(|m| m.get("slug").and_then(Value::as_str) == Some(t)))
            .or_else(|| {
                bundled.iter().rev().find(|m| m.get("visibility").and_then(Value::as_str) == Some("list"))
            })
            .unwrap_or_else(|| bundled.last().expect("bundled catalog is never empty"));
        let label = str_of(self.catalog.provider(provider), "label").unwrap_or(provider).to_string();
        let reset: [(&str, Value); 5] = [
            ("upgrade", Value::Null),
            ("availability_nux", Value::Null),
            ("service_tiers", json!([])),
            ("additional_speed_tiers", json!([])),
            ("default_service_tier", Value::Null),
        ];
        let mut entries = Vec::new();
        for (priority, (slug, name)) in wanted.into_iter().enumerate() {
            let mut entry = template.as_object().cloned().unwrap_or_default();
            for (key, value) in &reset {
                if entry.contains_key(*key) {
                    entry.insert(key.to_string(), value.clone());
                }
            }
            entry.insert("slug".into(), Value::String(slug));
            entry.insert("display_name".into(), Value::String(name));
            entry.insert("description".into(), Value::String(format!("via {label}")));
            entry.insert("priority".into(), Value::from(priority + 1));
            entry.insert("visibility".into(), Value::String("list".into()));
            entries.push(Value::Object(entry));
        }
        Ok(entries)
    }

    /// Write a catalog file; return its path as config.toml should name it.
    fn codex_write_catalog(&self, provider: &str, models: Vec<Value>) -> Result<String> {
        let parent = self.config_path().parent().map(Path::to_path_buf).unwrap_or_default();
        let path = parent.join(format!("{CATALOG_PREFIX}{provider}.json"));
        atomic_write(&path, &(to_json_indent(&json!({"models": models}), 1) + "\n"))?;
        let home = expand("~");
        Ok(match path.strip_prefix(&home) {
            Ok(relative) => format!("~/{}", relative.display()), // the same on every machine
            Err(_) => path_str(&path),
        })
    }

    fn is_plugpanel_catalog(value: Option<&str>) -> bool {
        value
            .filter(|v| !v.is_empty())
            .and_then(|v| Path::new(v).file_name().map(|n| n.to_string_lossy().into_owned()))
            .is_some_and(|name| {
                [CATALOG_PREFIX, LEGACY_CATALOG_PREFIX].iter().any(|prefix| name.starts_with(prefix))
            })
    }

    fn codex_set(&self, provider: &str) -> Result<String> {
        let path = self.config_path();
        let spec = self.provider_spec(provider)?;
        let (model_provider, table) = self.codex_provider_table(provider)?;
        let model = str_of(spec, "model").unwrap_or("").to_string();
        let mut lines = codex_lines(&path)?;
        let mut values: Vec<(&str, String)> =
            vec![("model", model.clone()), ("model_provider", model_provider.clone())];
        if let Some(effort) = crate::catalog::effort_of(spec) {
            values.push(("model_reasoning_effort", effort));
        }
        let mut note = String::new();
        let mut catalog = None;
        if truthy(spec.get("models")) {
            match self.codex_bundled_catalog() {
                Some(bundled) => {
                    let entries = self.codex_catalog_entries(provider, &bundled)?;
                    catalog = Some(self.codex_write_catalog(provider, entries)?);
                }
                None => note = "; model list not written (codex debug models failed)".into(),
            }
        }
        if let Some(catalog) = catalog {
            values.push((CATALOG_KEY, catalog));
        } else if Self::is_plugpanel_catalog(get_top_level(&lines, CATALOG_KEY).as_deref()) {
            lines = remove_top_level(&lines, &[CATALOG_KEY]);
        }
        lines = set_top_level(&lines, &values);
        let config = parse_toml(&lines, &path)?;
        if let Some(table) = table {
            let existing = object(config.get("model_providers"));
            if !existing.contains_key(&model_provider) {
                lines.push(toml_table(&format!("model_providers.{model_provider}"), &table)?);
            }
        }
        parse_toml(&lines, &path)?;
        atomic_write(&path, &lines.concat())?;
        Ok(format!("codex: {provider} ({model} via {model_provider}, {}){note}", path.display()))
    }

    pub fn clear_effort(&self) -> Result<()> {
        if self.kind == Kind::Codex {
            let path = self.config_path();
            if path.exists() {
                let lines = remove_top_level(&codex_lines(&path)?, &["model_reasoning_effort"]);
                atomic_write(&path, &lines.concat())?;
            }
        }
        Ok(())
    }

    fn codex_status(&self) -> Result<Status> {
        let path = self.config_path();
        let config = parse_toml(&codex_lines(&path)?, &path)?;
        let model_provider = config.get("model_provider").cloned().unwrap_or_else(|| json!("openai"));
        let model = config.get("model").map(value_text).unwrap_or_else(|| "default model".into());
        self.match_status("model_provider", &model_provider, model)
    }

    fn codex_launch_args(&self, provider: &str) -> Result<Vec<String>> {
        // -c and -m are global flags: they must precede any subcommand.
        let spec = self.provider_spec(provider)?;
        let (model_provider, table) = self.codex_provider_table(provider)?;
        let mut args = vec![
            "-c".to_string(),
            format!("model_provider={model_provider}"),
            "-m".into(),
            str_of(spec, "model").unwrap_or("").to_string(),
        ];
        if let Some(effort) = crate::catalog::effort_of(spec) {
            args.push("-c".to_string());
            args.push(format!("model_reasoning_effort={effort}"));
        }
        let path = self.config_path();
        let lines = codex_lines(&path)?;
        let existing = object(parse_toml(&lines, &path)?.get("model_providers"));
        if let Some(table) = table {
            if !existing.contains_key(&model_provider) {
                let inline =
                    format!("model_providers.{model_provider}={}", toml_value(&Value::Object(table))?);
                args.splice(0..0, ["-c".to_string(), inline]);
            }
        }
        // Keep the picker in step with a one-shot provider: its own list, or
        // the stock list when config.toml points at another provider's list.
        let current = get_top_level(&lines, CATALOG_KEY);
        let has_models = truthy(spec.get("models"));
        if has_models || Self::is_plugpanel_catalog(current.as_deref()) {
            if let Some(bundled) = self.codex_bundled_catalog() {
                let models =
                    if has_models { self.codex_catalog_entries(provider, &bundled)? } else { bundled };
                let catalog = self.codex_write_catalog(provider, models)?;
                let flag = format!("{CATALOG_KEY}={}", toml_value(&Value::String(catalog))?);
                args.splice(0..0, ["-c".to_string(), flag]);
            }
        }
        Ok(args)
    }

    // -- OpenCode and Kilo (a fork of OpenCode): same config and state layout --

    fn config_names(&self) -> &'static [&'static str] {
        match self.kind {
            Kind::Kilo => &["kilo.jsonc", "kilo.json"],
            _ => &["opencode.jsonc", "opencode.json", "config.json"],
        }
    }

    pub fn state_path(&self) -> PathBuf {
        match str_of(self.spec, "state").filter(|s| !s.is_empty()) {
            Some(configured) => expand(configured),
            None => xdg("XDG_STATE_HOME", "~/.local/state").join(self.name).join("model.json"),
        }
    }

    fn models(&self, provider: &str) -> Result<(String, String)> {
        let spec = self.provider_spec(provider)?;
        let Some(model) = str_of(spec, "model").filter(|m| m.contains('/')) else {
            bail!("{}: provider '{provider}' needs model = \"<provider>/<model>\"", self.name);
        };
        let small = str_of(spec, "small_model").filter(|s| !s.is_empty()).unwrap_or(model);
        Ok((model.to_string(), small.to_string()))
    }

    fn opencode_set(&self, provider: &str) -> Result<String> {
        let path = self.config_path();
        let (model, small_model) = self.models(provider)?;
        let mut note = String::new();
        if jsonc_has_comments(&path) {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let backup = path.with_file_name(format!("{name}.bak"));
            fs::copy(crate::util::realpath(&path), &backup)
                .map_err(|e| Error(format!("cannot back up {}: {e}", path.display())))?;
            note = format!("; comments were dropped, original kept at {}", backup.display());
        }
        let mut settings = read_json(&path, true)?;
        settings.insert("model".into(), Value::String(model.clone()));
        settings.insert("small_model".into(), Value::String(small_model));
        write_json(&path, &settings)?;

        // Kilo keeps the active model in its state file and prefers it over
        // the config, so both move together; OpenCode gets its recent list.
        let state_path = self.state_path();
        let (provider_id, model_id) =
            model.split_once('/').map(|(p, m)| (p.to_string(), m.to_string())).unwrap_or_default();
        let mut state = read_json(&state_path, false)?;
        if self.kind == Kind::Kilo {
            let mut models = object(state.get("model"));
            models.insert("code".into(), json!({"providerID": provider_id, "modelID": model_id}));
            state.insert("model".into(), Value::Object(models));
        }
        let recent: Vec<Value> = state
            .get("recent")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|item| {
                !(item.get("providerID").and_then(Value::as_str) == Some(&provider_id)
                    && item.get("modelID").and_then(Value::as_str) == Some(&model_id))
            })
            .collect();
        let mut new_recent = vec![json!({"providerID": provider_id, "modelID": model_id})];
        new_recent.extend(recent.into_iter().take(9));
        state.insert("recent".into(), Value::Array(new_recent));
        let mut variants = object(state.get("variant"));
        if !variants.contains_key(&model) {
            variants.insert(model.clone(), json!("default"));
        }
        state.insert("variant".into(), Value::Object(variants));
        write_json(&state_path, &state)?;

        if self.kind == Kind::OpenCode {
            let reloaded = self.reload_running(&process_env());
            if reloaded > 0 {
                let plural = if reloaded == 1 { "" } else { "s" };
                note += &format!("; reloaded {reloaded} open folder{plural} in the running server");
            }
        }
        Ok(format!("{}: {provider} ({model}, {}{note})", self.name, path.display()))
    }

    /// Make OpenCode 2.x's background service pick up the new model.
    ///
    /// The service loads config once per project folder and keeps it, so a
    /// folder that stays open (an Orca workspace, say) would keep the old
    /// model. Reload every folder it has loaded; never start a service.
    pub fn reload_running(&self, env: &Env) -> usize {
        let Ok(binary) = self.binary(env) else { return 0 };
        let call = |args: &[&str]| -> Option<String> {
            let argv: Vec<String> =
                std::iter::once(binary.clone()).chain(args.iter().map(|a| a.to_string())).collect();
            run(&argv, None, Some(env), Some(Duration::from_secs(15)))
                .filter(|o| o.success())
                .map(|o| o.stdout)
        };
        if !call(&["service", "status"]).unwrap_or_default().trim().starts_with("http") {
            return 0;
        }
        let listing = call(&["api", "debug.location.list"]).unwrap_or_else(|| "[]".into());
        let Ok(Value::Array(locations)) = serde_json::from_str::<Value>(&listing) else { return 0 };
        let mut reloaded = 0;
        for location in locations {
            let Some(directory) = location.get("directory").and_then(Value::as_str) else { continue };
            let query = format!("{}={}", url_quote("location[directory]"), url_quote(directory));
            if call(&["api", "POST", &format!("/api/location/reload?{query}")]).is_some() {
                reloaded += 1;
            }
        }
        reloaded
    }

    fn opencode_state_model(&self) -> Result<String> {
        if self.kind != Kind::Kilo {
            return Ok(String::new());
        }
        let state = read_json(&self.state_path(), false)?;
        let code = object(object(state.get("model")).get("code"));
        match (str_of(&code, "providerID"), str_of(&code, "modelID")) {
            (Some(p), Some(m)) if !p.is_empty() && !m.is_empty() => Ok(format!("{p}/{m}")),
            _ => Ok(String::new()),
        }
    }

    fn opencode_config_model(&self) -> Result<String> {
        let settings = read_json(&self.config_path(), true)?;
        Ok(match settings.get("model") {
            // OpenCode 2.x writes {"providerID": ..., "model": ...}.
            Some(Value::Object(m)) => match (str_of(m, "providerID"), str_of(m, "model")) {
                (Some(p), Some(id)) if !p.is_empty() && !id.is_empty() => format!("{p}/{id}"),
                _ => String::new(),
            },
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        })
    }

    fn opencode_status(&self) -> Result<Status> {
        let config_model = self.opencode_config_model()?;
        let state_model = self.opencode_state_model()?;
        let model = if self.kind == Kind::Kilo {
            if state_model.is_empty() {
                config_model
            } else {
                state_model
            }
        } else if config_model.is_empty() {
            state_model
        } else {
            config_model
        };
        if model.is_empty() {
            return Ok(Status::new(None, NOT_CONFIGURED));
        }
        let providers = self.catalog.tool_providers(self.name)?;
        for (name, spec) in providers {
            if spec.get("model").and_then(Value::as_str) == Some(&model) {
                return Ok(Status::new(Some(name), model));
            }
        }
        let prefix = model.split('/').next().unwrap_or("").to_string();
        for (name, spec) in providers {
            let theirs = spec.get("model").and_then(Value::as_str).unwrap_or("");
            if theirs.split('/').next() == Some(prefix.as_str()) {
                return Ok(Status::new(Some(name), model));
            }
        }
        Ok(Status::new(None, model))
    }

    fn opencode_launch_args(&self, provider: &str, env: &mut Env) -> Result<Vec<String>> {
        // OpenCode 2.x has no top-level --model, so the model goes in as
        // inline config (1.x reads it too), merged over any the caller set.
        let (model, small_model) = self.models(provider)?;
        let mut inline = match env.get("OPENCODE_CONFIG_CONTENT").map(|t| serde_json::from_str::<Value>(t)) {
            Some(Ok(Value::Object(map))) => map,
            _ => Map::new(),
        };
        inline.insert("model".into(), Value::String(model));
        inline.insert("small_model".into(), Value::String(small_model));
        env.insert("OPENCODE_CONFIG_CONTENT".into(), python_json(&Value::Object(inline)));
        // 2.x sessions otherwise attach to a shared background service, which
        // never sees this process's keys or inline config.
        Ok(if self.has_standalone(env) { vec!["--standalone".into()] } else { Vec::new() })
    }

    fn has_standalone(&self, env: &Env) -> bool {
        let Ok(binary) = self.binary(env) else { return false };
        let argv = vec![binary, "--help".into()];
        run(&argv, None, Some(env), Some(Duration::from_secs(15)))
            .map(|o| format!("{}{}", o.stdout, o.stderr).contains("--standalone"))
            .unwrap_or(false)
    }

    // -- Pi and Hermes --------------------------------------------------------

    fn ids(&self, provider: &str) -> Result<(String, String)> {
        let spec = self.provider_spec(provider)?;
        match (str_of(spec, "provider"), str_of(spec, "model")) {
            (Some(target), Some(model)) => Ok((target.to_string(), model.to_string())),
            _ => bail!("{}: provider '{provider}' needs provider and model", self.name),
        }
    }

    fn pi_set(&self, provider: &str) -> Result<String> {
        let path = self.config_path();
        let (target, model) = self.ids(provider)?;
        let mut settings = read_json(&path, false)?;
        let spec = self.provider_spec(provider)?;
        settings.insert("defaultProvider".into(), json!(target));
        settings.insert("defaultModel".into(), json!(model));
        settings.insert("enabledModels".into(), json!([format!("{target}/{model}")]));
        if let Some(effort) = crate::catalog::effort_of(spec) {
            settings.insert("defaultThinkingLevel".into(), json!(effort));
        } else {
            settings.shift_remove("defaultThinkingLevel");
        }
        write_json(&path, &settings)?;
        Ok(format!("pi: {provider} ({target}/{model}, {})", path.display()))
    }

    fn pi_status(&self) -> Result<Status> {
        let settings = read_json(&self.config_path(), false)?;
        let target = settings.get("defaultProvider").cloned().filter(truthy_value);
        let Some(target) = target else { return Ok(Status::new(None, NOT_CONFIGURED)) };
        let model = settings.get("defaultModel").map(value_text).unwrap_or_else(|| "None".into());
        let detail = format!("{}/{model}", value_text(&target));
        self.match_status("provider", &target, detail)
    }

    fn hermes(&self, args: &[&str]) -> Result<String> {
        let binary = self.binary(&process_env())?;
        let argv: Vec<String> = std::iter::once(binary).chain(args.iter().map(|a| a.to_string())).collect();
        let output = run(&argv, None, None, None)
            .ok_or_else(|| Error(format!("hermes {} failed to start", args.join(" "))))?;
        if !output.success() {
            let message = if output.stderr.is_empty() { &output.stdout } else { &output.stderr };
            bail!("hermes {} failed: {}", args.join(" "), message.trim());
        }
        Ok(output.stdout.trim().to_string())
    }

    fn hermes_set(&self, provider: &str) -> Result<String> {
        // Hermes' own writer keeps plugins, skills and unrelated settings.
        let (target, model) = self.ids(provider)?;
        self.hermes(&["config", "set", "model.provider", &target])?;
        self.hermes(&["config", "set", "model.default", &model])?;
        Ok(format!("hermes: {provider} ({target}/{model})"))
    }

    fn hermes_status(&self) -> Result<Status> {
        let target = self.hermes(&["config", "get", "model.provider"])?;
        let model = self.hermes(&["config", "get", "model.default"])?;
        if target.is_empty() {
            return Ok(Status::new(None, NOT_CONFIGURED));
        }
        self.match_status("provider", &Value::String(target.clone()), format!("{target}/{model}"))
    }

    // -- GitHub Copilot CLI ---------------------------------------------------
    //
    // GitHub-hosted models plus BYOK providers in providers.json. Both kinds
    // coexist, so the permanent switch only moves `model` in settings.json; a
    // BYOK provider is added to providers.json (with an `apiKeyCommand`,
    // never the key) when it is missing.

    fn copilot_home(&self) -> PathBuf {
        env_dir("COPILOT_HOME", "~/.copilot")
    }

    pub fn providers_path(&self) -> PathBuf {
        let configured = str_of(self.spec, "providers_config")
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| std::env::var("COPILOT_PROVIDERS_CONFIG").ok().filter(|v| !v.is_empty()));
        match configured {
            Some(path) => expand(path),
            None => self.copilot_home().join("providers.json"),
        }
    }

    fn copilot_entry(&self, provider: &str) -> Result<Option<Object>> {
        let mut entry = object(self.provider_spec(provider)?.get("provider_entry"));
        if entry.is_empty() {
            return Ok(None);
        }
        if str_of(&entry, "name").is_none() || str_of(&entry, "baseUrl").is_none() {
            bail!("copilot: provider '{provider}' provider_entry needs name and baseUrl");
        }
        if let Some(command) = self.credential_command(provider) {
            if !["apiKey", "apiKeyCommand", "bearerToken"].iter().any(|k| entry.contains_key(*k)) {
                entry.insert("apiKeyCommand".into(), Value::String(copilot_shell_command(&command)));
            }
        }
        Ok(Some(entry))
    }

    /// The value `--model` and settings.json take: `<provider>/<id>` for BYOK.
    fn copilot_model(&self, provider: &str) -> Result<String> {
        let Some(model) = str_of(self.provider_spec(provider)?, "model") else {
            bail!("copilot: provider '{provider}' needs model");
        };
        Ok(match self.copilot_entry(provider)? {
            Some(entry) => format!("{}/{model}", str_of(&entry, "name").unwrap_or("")),
            None => model.to_string(),
        })
    }

    /// Add the provider and model to a providers.json registry if missing.
    fn copilot_with_entry(&self, registry: &Object, provider: &str) -> Result<Object> {
        let Some(entry) = self.copilot_entry(provider)? else { return Ok(registry.clone()) };
        let name = str_of(&entry, "name").unwrap_or("").to_string();
        let mut registry = registry.clone();
        let mut providers = registry.get("providers").and_then(Value::as_array).cloned().unwrap_or_default();
        if !providers.iter().any(|p| p.get("name").and_then(Value::as_str) == Some(&name)) {
            providers.push(Value::Object(entry));
        }
        let mut models = registry.get("models").and_then(Value::as_array).cloned().unwrap_or_default();
        let model_id = str_of(self.provider_spec(provider)?, "model").unwrap_or("").to_string();
        let listed = models.iter().any(|m| {
            m.get("provider").and_then(Value::as_str) == Some(&name)
                && m.get("id").and_then(Value::as_str) == Some(&model_id)
        });
        if !listed {
            models.push(json!({"id": model_id, "provider": name}));
        }
        registry.insert("providers".into(), Value::Array(providers));
        registry.insert("models".into(), Value::Array(models));
        Ok(registry)
    }

    fn copilot_set(&self, provider: &str) -> Result<String> {
        let model = self.copilot_model(provider)?;
        if self.copilot_entry(provider)?.is_some() {
            let path = self.providers_path();
            let registry = read_json(&path, false)?;
            let updated = self.copilot_with_entry(&registry, provider)?;
            if updated != registry {
                write_json(&path, &updated)?;
            }
        }
        let path = self.config_path();
        let mut settings = read_json(&path, false)?;
        settings.insert("model".into(), Value::String(model.clone()));
        write_json(&path, &settings)?;
        Ok(format!("copilot: {provider} ({model}, {})", path.display()))
    }

    fn copilot_status(&self) -> Result<Status> {
        let settings = read_json(&self.config_path(), false)?;
        let Some(model) = settings.get("model").filter(|v| truthy_value(v)) else {
            return Ok(Status::new(None, NOT_CONFIGURED));
        };
        let model = value_text(model);
        let prefix = model.split('/').next().unwrap_or("").to_string();
        let mut hosted: Option<String> = None;
        for (name, spec) in self.catalog.tool_providers(self.name)? {
            let entry = object(spec.get("provider_entry"));
            if !entry.is_empty() && str_of(&entry, "name") == Some(prefix.as_str()) {
                return Ok(Status::new(Some(name), model));
            }
            if entry.is_empty() && hosted.is_none() {
                hosted = Some(name.clone());
            }
        }
        // Anything that is not a BYOK provider's model is GitHub-hosted.
        Ok(Status { provider: hosted, detail: model })
    }

    fn copilot_launch_args(&self, provider: &str, env: &mut Env) -> Result<Vec<String>> {
        if self.copilot_entry(provider)?.is_some() {
            // A one-shot never edits providers.json: run against a copy that
            // has the provider (it holds a key command, not the key).
            let registry = self.copilot_with_entry(&read_json(&self.providers_path(), false)?, provider)?;
            let path = xdg("XDG_CACHE_HOME", "~/.cache")
                .join("plugpanel")
                .join(format!("copilot-providers-{provider}.json"));
            write_json(&path, &registry)?;
            env.insert("COPILOT_PROVIDERS_CONFIG".into(), path_str(&path));
        }
        Ok(vec!["--model".into(), self.copilot_model(provider)?])
    }
    // -- Antigravity -----------------------------------------------------------

    /// Antigravity reads `~/.gemini/antigravity-cli/settings.json`. A switch
    /// sets the keys that choose the provider and model: an empty
    /// `modelProvider` means the signed-in Google account, `"gemini"` means a
    /// Gemini API key in `GEMINI_API_KEY`. `model` is written as the label
    /// `antigravity models` prints (identifiers do not resolve there).
    ///
    /// OpenCode Go and OpenCode API are different: both serve their models on
    /// a Gemini-compatible endpoint that needs a bridge plugpanel starts per
    /// launch. Bridge mode also writes api-key mode plus the provider's custom
    /// models into settings.json so raw `agy`, the IDE and Orca see them, and
    /// records the mode in plugpanel's own state file.
    fn antigravity_state_path(&self) -> PathBuf {
        crate::util::config_dir().join("antigravity.state")
    }

    /// The Antigravity desktop app (the part of Google's Gemini app) reads its
    /// settings from the `antigravity` app-data dir, beside the CLI's
    /// `antigravity-cli` settings file.
    fn antigravity_app_config_path(&self) -> PathBuf {
        expand("~/.gemini/antigravity/settings.json")
    }

    fn antigravity_state(&self) -> Option<String> {
        let text = crate::files::read_text(&self.antigravity_state_path()).ok()?;
        let text = text.trim().to_string();
        (!text.is_empty() && self.catalog.tool_providers(self.name).ok()?.contains_key(&text)).then_some(text)
    }

    /// Every Antigravity provider that is served through the loopback bridge.
    fn antigravity_bridge_providers(&self) -> Vec<String> {
        self.catalog
            .tool_providers(self.name)
            .map(|providers| {
                providers
                    .iter()
                    .filter(|(_, spec)| spec.as_object().is_some_and(|o| truthy(o.get("go_bridge"))))
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// All model ids owned by any bridged provider, for stripping entries
    /// when switching to a provider that is not bridged (or to another one).
    fn antigravity_bridge_slugs(&self) -> Vec<String> {
        let mut slugs = Vec::new();
        for provider in self.antigravity_bridge_providers() {
            for option in antigravity_bridge_choices(self.catalog, &provider) {
                if !slugs.contains(&option.id) {
                    slugs.push(option.id);
                }
            }
        }
        slugs
    }

    fn antigravity_set(&self, provider: &str) -> Result<String> {
        let path = self.config_path();
        let spec = self.provider_spec(provider)?;
        let uses_bridge = truthy(spec.get("go_bridge"));
        let state_path = self.antigravity_state_path();
        let bridge_slugs = self.antigravity_bridge_slugs();
        if uses_bridge {
            // Bridge mode writes its api-key settings to the CLI settings file:
            // modelProvider gemini, the selected model and that provider's
            // custom models. The Gemini app's Antigravity panel does not honour
            // a custom Gemini base URL the way the CLI does; putting it in
            // api-key mode there leaves it stuck on "Loading models...", so
            // remove any app settings we may have written and let the app stay
            // on its Google account.
            let _ = std::fs::remove_file(self.antigravity_app_config_path());
            let mut settings = read_json(&path, false)?;
            let mut custom_config = object(settings.get("customModelsConfig"));
            let mut custom_models = object(custom_config.get("customModels"));
            custom_models.retain(|key, value| !Self::antigravity_bridge_entry(key, value, &bridge_slugs));
            for (key, value) in self.antigravity_bridge_models(provider) {
                custom_models.insert(key, value);
            }
            custom_config.insert("customModels".into(), Value::Object(custom_models));
            settings.insert("customModelsConfig".into(), Value::Object(custom_config));
            settings.insert("modelProvider".into(), Value::String("gemini".into()));
            match str_of(spec, "model").filter(|model| !model.is_empty()) {
                Some(model) => {
                    settings.insert("model".into(), Value::String(model.to_string()));
                }
                None => {
                    settings.shift_remove("model");
                }
            }
            write_json(&path, &settings)?;
            crate::files::atomic_write(&state_path, &format!("{provider}\n"))?;
            return Ok(format!(
                "antigravity: {provider} ({}, {})",
                str_of(spec, "model").unwrap_or("tool default"),
                state_path.display()
            ));
        }
        // Any other provider leaves bridge mode and writes settings.json as usual.
        let _ = std::fs::remove_file(&state_path);
        let mut settings = read_json(&path, false)?;
        Self::antigravity_strip_bridge_models(&mut settings, &bridge_slugs);
        match str_of(spec, "model_provider") {
            Some(value) if !value.is_empty() => {
                settings.insert("modelProvider".into(), Value::String(value.to_string()));
            }
            _ => {
                settings.shift_remove("modelProvider");
            }
        }
        match str_of(spec, "model").filter(|model| !model.is_empty()) {
            Some(model) => {
                settings.insert("model".into(), Value::String(model.to_string()));
            }
            None => {
                settings.shift_remove("model");
            }
        }
        write_json(&path, &settings)?;
        // Drop the bridge-mode app settings we wrote, keeping any keys the app
        // itself may have added; remove the file when nothing is left.
        let app_path = self.antigravity_app_config_path();
        if app_path.exists() {
            let mut app_settings = read_json(&app_path, false)?;
            Self::antigravity_strip_bridge_models(&mut app_settings, &bridge_slugs);
            app_settings.shift_remove("modelProvider");
            app_settings.shift_remove("model");
            if app_settings.is_empty() {
                let _ = std::fs::remove_file(&app_path);
            } else {
                write_json(&app_path, &app_settings)?;
            }
        }
        Ok(format!(
            "antigravity: {provider} ({}, {})",
            str_of(spec, "model").unwrap_or("tool default"),
            path.display()
        ))
    }

    /// The bridged provider whose custom models appear in `custom`, if any.
    fn antigravity_legacy_bridge_provider(&self, custom: &Object) -> Option<String> {
        for provider in self.antigravity_bridge_providers() {
            let slugs: Vec<String> = antigravity_bridge_choices(self.catalog, &provider)
                .into_iter()
                .map(|option| option.id)
                .collect();
            if custom.iter().any(|(key, value)| Self::antigravity_bridge_entry(key, value, &slugs)) {
                return Some(provider);
            }
        }
        None
    }

    fn antigravity_status(&self) -> Result<Status> {
        if let Some(provider) = self.antigravity_state() {
            let model = self
                .provider_spec(&provider)
                .ok()
                .and_then(|spec| str_of(spec, "model"))
                .filter(|model| !model.is_empty())
                .map(String::from)
                .unwrap_or_else(|| "tool default".into());
            return Ok(Status::new(Some(&provider), model));
        }
        let settings = read_json(&self.config_path(), false)?;
        let detail = str_of(&settings, "model")
            .filter(|model| !model.is_empty())
            .map(String::from)
            .unwrap_or_else(|| "tool default".into());
        let model_provider = str_of(&settings, "modelProvider").unwrap_or("");
        if model_provider == "gemini" {
            // Older plugpanel wrote bridge state into settings.json; report
            // the bridged provider until the next switch cleans it up.
            let custom = object(object(settings.get("customModelsConfig")).get("customModels"));
            if let Some(provider) = self.antigravity_legacy_bridge_provider(&custom) {
                return Ok(Status::new(Some(&provider), detail));
            }
            return Ok(Status::new(Some("gemini"), detail));
        }
        Ok(Status::new(Some("google"), detail))
    }

    /// Remove bridged providers' custom-model entries from `settings`, keeping
    /// the user's own custom models and dropping an empty section. Returns
    /// whether anything was removed.
    fn antigravity_strip_bridge_models(settings: &mut Object, bridge_slugs: &[String]) -> bool {
        let mut custom_config = object(settings.get("customModelsConfig"));
        let mut custom_models = object(custom_config.get("customModels"));
        let before = custom_models.len();
        custom_models.retain(|key, value| !Self::antigravity_bridge_entry(key, value, bridge_slugs));
        if custom_models.len() == before {
            return false;
        }
        if custom_models.is_empty() {
            custom_config.shift_remove("customModels");
        } else {
            custom_config.insert("customModels".into(), Value::Object(custom_models));
        }
        if custom_config.is_empty() {
            settings.shift_remove("customModelsConfig");
        } else {
            settings.insert("customModelsConfig".into(), Value::Object(custom_config));
        }
        true
    }

    /// A bridged provider's models rendered as Antigravity custom-model
    /// entries. Slugs are used as key, id and label so `--model <slug>` and
    /// the picker agree.
    fn antigravity_bridge_models(&self, provider: &str) -> Object {
        let mut models = Object::new();
        for option in antigravity_bridge_choices(self.catalog, provider) {
            let slug = option.id;
            models.insert(
                slug.clone(),
                json!({
                    "modelId": slug,
                    "modelName": format!("gemini-api://{slug}"),
                    "label": slug,
                    "apiProvider": "API_PROVIDER_GOOGLE_GEMINI",
                    "maxTokens": 1048576,
                    "modelFeatures": {
                        "supportsImages": false,
                        "supportsPdf": false,
                        "supportsToolCalls": true,
                        "zeroShotCapable": true,
                    },
                }),
            );
        }
        models
    }

    fn antigravity_bridge_entry(key: &str, value: &Value, slugs: &[String]) -> bool {
        slugs.iter().any(|slug| slug == key)
            && value
                .get("modelName")
                .and_then(Value::as_str)
                .is_some_and(|name| name == format!("gemini-api://{key}"))
    }

    /// The `--settings` JSON for one launch: the provider mode, plus the
    /// bridged provider's custom models when the bridge is in use. Nothing is
    /// written to disk.
    fn antigravity_settings_override(&self, provider: &str) -> Result<Value> {
        let spec = self.provider_spec(provider)?;
        let model_provider = spec.get("model_provider").and_then(Value::as_str).unwrap_or("");
        let mut settings = json!({"modelProvider": model_provider});
        if truthy(spec.get("go_bridge")) {
            settings["customModelsConfig"] = json!({
                "customModels": Value::Object(self.antigravity_bridge_models(provider)),
            });
        }
        Ok(settings)
    }

    /// One-shots never touch settings.json: `--settings` overrides the mode
    /// and model definitions for this session (`""` forces sign-in over an
    /// API-key file) and `--model` picks the model; the key travels in
    /// `GEMINI_API_KEY`. For a bridged provider, a loopback bridge is started
    /// and pointed at by `GOOGLE_GEMINI_BASE_URL`.
    fn antigravity_launch_args(&self, provider: &str, env: &mut Env) -> Result<Vec<String>> {
        let spec = self.provider_spec(provider)?;
        if truthy(spec.get("go_bridge")) {
            let target = str_of(spec, "bridge_url")
                .filter(|url| !url.is_empty())
                .unwrap_or("https://opencode.ai/inference/go/google");
            let session: String =
                crate::util::random_bytes(12).iter().map(|byte| format!("{byte:02x}")).collect();
            let port =
                crate::gemini_bridge::start_for(provider, target, &format!("ses_plugpanel_{session}"))?;
            env.insert("GOOGLE_GEMINI_BASE_URL".into(), format!("http://127.0.0.1:{port}"));
        }
        let mut args =
            vec!["--settings".to_string(), self.antigravity_settings_override(provider)?.to_string()];
        if let Some(model) = str_of(spec, "model").filter(|model| !model.is_empty()) {
            args.push("--model".into());
            args.push(model.to_string());
        }
        Ok(args)
    }
}

fn truthy_value(value: &Value) -> bool {
    truthy(Some(value))
}

/// Copilot runs apiKeyCommand through a shell: write a path under the home
/// directory as $HOME/..., so a providers.json shared between machines with
/// different home paths keeps working.
fn copilot_shell_command(command: &[String]) -> String {
    let text = shell_join(command);
    let home = path_str(&home_dir());
    let first = &command[0];
    if first.starts_with(&format!("{home}/")) && shell_quote(first) == *first {
        return format!("$HOME{}", &text[home.len()..]);
    }
    text
}

/// JSON the way Python's `json.dumps(value)` writes it: `", "` and `": "`.
pub fn python_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let items: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", Value::String(k.clone()), python_json(v)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(python_json).collect::<Vec<_>>().join(", ")),
        other => other.to_string(),
    }
}

/// Where a harness's binary is on PATH (plugpanel's shims skipped), if installed.
pub fn which_harness(tool: &Tool) -> Option<String> {
    which(&tool.binary_name(), &process_env())
}
