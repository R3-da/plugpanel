//! The `plugpanel` command line.

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::Command;

use serde_json::{json, Value};

use crate::catalog::{self, user_catalog_path, Catalog};
use crate::credentials;
use crate::keystore;
use crate::shims;
use crate::sys;
use crate::tools::{self, canonical_name, which_harness};
use crate::util::{expand, process_env, shell_split};
use crate::{bail, Error, Result, VERSION};

const USAGE: &str = "usage: plugpanel [-h] [--version] [--catalog CATALOG] \
{status,use,run,key,login,providers,models,model,effort,catalog,init,doctor,install-shims,ui,uninstall-shims,bridge} ...";

const HELP: &str = "\
Switch coding-agent harnesses between subscriptions and API providers.

commands:
  status [tool ...]            show each harness's provider
  use <tool> [provider]        persistently switch a harness's provider
  run <tool> [provider|default] [--] [args ...]
                               launch a harness, optionally on another provider for this run only
  key [get|set|remove|list] <credential>
                               print, save or remove an API key
  login <tool>                 run a harness's own subscription login
  providers [tool ...]         list the providers and models each harness can use
  models [tool] [provider] [--json] [--catalog] [--refresh]
                               list the models each link can pick, from the provider
  model <tool> <provider> [model] [--reset]
                               show or pick the model for one harness on one provider
  effort <tool> <provider> [level] [--reset]
                               show or pick the reasoning effort (low, medium, high, xhigh)
  catalog [--path]             print the merged catalog as JSON
  init [--force]               write a starter user catalog
  doctor                       check binaries, configs and credentials
  install-shims [tool ...] [--dir DIR] [--wrap] [--force] [--command CMD]
                               create ccuse, cxuse, claude-go, codex-or, ...
  ui [--port PORT] [--no-open] open the routing page in your browser
  uninstall-shims [--dir DIR]  remove commands created by install-shims
  bridge [--port N] [--provider NAME] [--target URL] [--credential NAME]
                               run a loopback bridge from a Gemini-API client to
                               OpenCode (default provider go, 127.0.0.1:48721);
                               the key comes from the catalog credential, not
                               the client

options:
  -h, --help                   show this help message and exit
  --version                    show program's version number and exit
  --catalog CATALOG            catalog file (default: $PLUGPANEL_CATALOG or ~/.config/plugpanel/catalog.toml)

examples:
  plugpanel status                    every harness and its provider
  plugpanel use codex go              Codex on OpenCode Go from now on
  plugpanel use claude sub            Claude Code back on the subscription
  plugpanel run kilo openrouter       one OpenRouter session, config untouched
  plugpanel run codex go -- exec \"fix the tests\"
  plugpanel models codex go           which models Codex can use on OpenCode Go
  plugpanel model codex go kimi-k3    Codex on OpenCode Go, on Kimi K3
  plugpanel install-shims             ccuse, cxuse, claude-go, codex-or, ...
  plugpanel ui                        drag harnesses onto providers in a browser
";

pub const STARTER_CATALOG: &str = r#"# plugpanel catalog: merged on top of the built-in defaults.
# See every default with `plugpanel catalog`. Only list what you change.

# Example: read the OpenCode Go key from 1Password instead.
# [credentials.opencode-go]
# sources = [{ command = ["op", "read", "op://Private/OpenCode Go/credential"] }]

# Example: use a different model for Codex on OpenCode Go.
# [tools.codex.providers.go]
# model = "glm-5.3"

# Models picked from the routing page or `plugpanel model` are written to
# ~/.config/plugpanel/models.toml and merged after this file.

# Example: keep the models in a dotfiles repository and merge them in.
# Included files are merged before this file's own keys.
# include = ["~/dotfiles/plugpanel.toml"]

# Example: if your configs are synced across machines, store "plugpanel"
# instead of an absolute path in Codex auth commands and apiKeyHelper.
# [settings]
# self = "plugpanel"
"#;

/// A usage error: argparse-style message, exit status 2.
struct Usage(String);

enum Outcome {
    Code(i32),
    Usage(Usage),
}

pub fn main(args: Vec<String>) -> i32 {
    match dispatch(args) {
        Ok(Outcome::Code(code)) => code,
        Ok(Outcome::Usage(Usage(message))) => {
            eprintln!("{USAGE}\nplugpanel: error: {message}");
            2
        }
        Err(error) => {
            eprintln!("plugpanel: {error}");
            1
        }
    }
}

struct Global {
    catalog: Option<PathBuf>,
}

impl Global {
    fn catalog(&self) -> Result<Catalog> {
        Catalog::load(self.catalog.as_deref())
    }
}

fn dispatch(args: Vec<String>) -> Result<Outcome> {
    let mut global = Global { catalog: None };
    let mut rest = args.into_iter().peekable();
    let command = loop {
        let Some(arg) = rest.next() else {
            return Ok(Outcome::Usage(Usage("the following arguments are required: command".into())));
        };
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}\n\n{HELP}");
                return Ok(Outcome::Code(0));
            }
            "--version" => {
                println!("plugpanel {VERSION}");
                return Ok(Outcome::Code(0));
            }
            "--catalog" => match rest.next() {
                Some(value) => global.catalog = Some(expand(value)),
                None => return Ok(Outcome::Usage(Usage("argument --catalog: expected one argument".into()))),
            },
            _ if arg.starts_with("--catalog=") => global.catalog = Some(expand(&arg["--catalog=".len()..])),
            _ => break arg,
        }
    };
    let rest: Vec<String> = rest.collect();
    let code = match command.as_str() {
        "status" => cmd_status(&global, &positional(&rest)?)?,
        "use" => {
            let (_, values) = split_flags(&rest, &[], &["--model"])?;
            let words = rest_positionals(&rest, &["--model"]);
            let model = values.get("--model").map(String::as_str);
            match words.as_slice() {
                [tool] => cmd_use(&global, tool, None, model)?,
                [tool, provider] => cmd_use(&global, tool, Some(provider), model)?,
                [] => return Ok(Outcome::Usage(Usage("the following arguments are required: tool".into()))),
                _ => return Ok(Outcome::Usage(Usage(format!("unrecognized arguments: {}", words[2..].join(" "))))),
            }
        }
        "models" => {
            let (flags, _) = split_flags(&rest, &["--json", "--catalog", "--refresh"], &[])?;
            cmd_models(
                &global,
                &rest_positionals(&rest, &[]),
                flags.contains(&"--json"),
                !flags.contains(&"--catalog"),
                flags.contains(&"--refresh"),
            )?
        }
        "model" => {
            let (flags, _) = split_flags(&rest, &["--reset"], &[])?;
            let words = rest_positionals(&rest, &[]);
            match words.as_slice() {
                [tool, provider] => {
                    cmd_model(&global, tool, provider, None, flags.contains(&"--reset"))?
                }
                [tool, provider, model] => {
                    cmd_model(&global, tool, provider, Some(model), flags.contains(&"--reset"))?
                }
                _ => {
                    return Ok(Outcome::Usage(Usage(
                        "the following arguments are required: tool, provider".into(),
                    )))
                }
            }
        }
        "effort" => {
            let (flags, _) = split_flags(&rest, &["--reset"], &[])?;
            let words = rest_positionals(&rest, &[]);
            match words.as_slice() {
                [tool, provider] => {
                    cmd_effort(&global, tool, provider, None, flags.contains(&"--reset"))?
                }
                [tool, provider, level] => {
                    cmd_effort(&global, tool, provider, Some(level), flags.contains(&"--reset"))?
                }
                _ => {
                    return Ok(Outcome::Usage(Usage(
                        "the following arguments are required: tool, provider".into(),
                    )))
                }
            }
        }
        "run" => {
            let mut print = false;
            let mut words = rest.as_slice();
            while let Some(first) = words.first() {
                if first == "--print" {
                    print = true;
                    words = &words[1..];
                } else {
                    break;
                }
            }
            let Some((tool, tail)) = words.split_first() else {
                return Ok(Outcome::Usage(Usage("the following arguments are required: tool, rest".into())));
            };
            // argparse's REMAINDER drops one leading "--".
            let tail = if tail.first().map(String::as_str) == Some("--") { &tail[1..] } else { tail };
            cmd_run(&global, tool, tail, print)?
        }
        "key" => {
            if rest.is_empty() {
                return Ok(Outcome::Usage(Usage("the following arguments are required: [get|set|remove|list] credential".into())));
            }
            cmd_key(&global, &rest)?
        }
        "login" => match positional(&rest)?.as_slice() {
            [tool] => cmd_login(&global, tool)?,
            _ => return Ok(Outcome::Usage(Usage("the following arguments are required: tool".into()))),
        },
        "providers" => cmd_providers(&global, &positional(&rest)?)?,
        "catalog" => {
            let (flags, _) = split_flags(&rest, &["--path"], &[])?;
            cmd_catalog(&global, flags.contains(&"--path"))?
        }
        "init" => {
            let (flags, _) = split_flags(&rest, &["--force"], &[])?;
            cmd_init(&global, flags.contains(&"--force"))?
        }
        "doctor" => cmd_doctor(&global)?,
        "install-shims" => {
            let (flags, values) = split_flags(&rest, &["--wrap", "--force"], &["--dir", "--command"])?;
            let directory = values.get("--dir").cloned().unwrap_or_else(|| "~/.local/bin".into());
            let tools: Vec<String> = rest_positionals(&rest, &["--dir", "--command"]);
            cmd_install_shims(
                &global,
                &directory,
                &tools,
                flags.contains(&"--wrap"),
                flags.contains(&"--force"),
                values.get("--command").cloned(),
            )?
        }
        "uninstall-shims" => {
            let (_, values) = split_flags(&rest, &[], &["--dir"])?;
            let directory = expand(values.get("--dir").cloned().unwrap_or_else(|| "~/.local/bin".into()));
            let removed = shims::uninstall(&directory);
            println!("removed {} plugpanel commands from {}", removed.len(), directory.display());
            0
        }
        "bridge" => {
            let catalog = global.catalog()?;
            let (_, values) = split_flags(&rest, &[], &["--port", "--provider", "--target", "--credential"])?;
            let port: u16 = match values.get("--port") {
                Some(text) => text
                    .parse()
                    .map_err(|_| Error(format!("argument --port: invalid int value: '{text}'")))?,
                None => 48721,
            };
            let provider = match values.get("--provider") {
                Some(name) => catalog.resolve_provider("antigravity", name)?,
                None => "go".to_string(),
            };
            let bridge_spec = catalog.tool_providers("antigravity")?.get(&provider).and_then(Value::as_object);
            let target = values
                .get("--target")
                .cloned()
                .or_else(|| {
                    bridge_spec
                        .and_then(|spec| spec.get("bridge_url"))
                        .and_then(Value::as_str)
                        .filter(|url| !url.is_empty())
                        .map(String::from)
                })
                .unwrap_or_else(|| "https://opencode.ai/inference/go/google".into());
            let credential = values
                .get("--credential")
                .cloned()
                .or_else(|| catalog.credential_for("antigravity", &provider))
                .unwrap_or_else(|| "opencode-go".into());
            let session: String = crate::util::random_bytes(12)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let config = crate::gemini_bridge::Config {
                target,
                session: format!("ses_plugpanel_{session}"),
                credential: (!credential.is_empty()).then_some(credential),
                provider,
                rewrite_gemini_models: true,
            };
            crate::gemini_bridge::serve(port, config, |bound| {
                println!("plugpanel bridge: http://127.0.0.1:{bound}");
                std::io::stdout().flush().ok();
            })?;
            0
        }
        "ui" => {
            let (flags, values) = split_flags(&rest, &["--no-open"], &["--port"])?;
            let port: u16 = match values.get("--port") {
                Some(text) => match text.parse() {
                    Ok(port) => port,
                    Err(_) => return Ok(Outcome::Usage(Usage(format!("argument --port: invalid int value: '{text}'")))),
                },
                None => 0,
            };
            crate::ui::serve(port, global.catalog.clone(), !flags.contains(&"--no-open"))?;
            0
        }
        other => {
            return Ok(Outcome::Usage(Usage(format!(
                "argument command: invalid choice: '{other}' (choose from 'status', 'use', 'run', 'key', 'login', \
'providers', 'models', 'model', 'effort', 'catalog', 'init', 'doctor', 'install-shims', 'ui', 'uninstall-shims', 'bridge')"
            ))))
        }
    };
    Ok(Outcome::Code(code))
}

/// Positional words; any option is a usage error.
fn positional(args: &[String]) -> Result<Vec<String>> {
    if let Some(option) = args.iter().find(|a| a.starts_with('-') && a.len() > 1) {
        bail!("unrecognized arguments: {option}");
    }
    Ok(args.to_vec())
}

fn split_flags<'a>(
    args: &'a [String],
    switches: &[&'a str],
    valued: &[&'a str],
) -> Result<(Vec<&'a str>, std::collections::HashMap<&'a str, String>)> {
    let mut flags = Vec::new();
    let mut values = std::collections::HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(name) = switches.iter().find(|s| **s == arg) {
            flags.push(*name);
        } else if let Some(name) = valued.iter().find(|v| **v == arg) {
            let Some(value) = args.get(i + 1) else { bail!("argument {name}: expected one argument") };
            values.insert(*name, value.clone());
            i += 1;
        } else if let Some((name, value)) =
            valued.iter().find_map(|v| arg.strip_prefix(&format!("{v}=")).map(|val| (*v, val)))
        {
            values.insert(name, value.to_string());
        } else if arg.starts_with('-') && arg.len() > 1 {
            bail!("unrecognized arguments: {arg}");
        }
        i += 1;
    }
    Ok((flags, values))
}

fn rest_positionals(args: &[String], valued: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
            continue;
        }
        if valued.contains(&arg.as_str()) {
            skip = true;
        } else if !arg.starts_with('-') {
            out.push(arg.clone());
        }
    }
    out
}

fn status_line(name: &str, width: usize, provider: &str, detail: &str) -> String {
    format!("{name:<width$}  {provider:<12} {detail}")
}

fn cmd_status(global: &Global, wanted: &[String]) -> Result<i32> {
    let catalog = global.catalog()?;
    let names: Vec<String> = if wanted.is_empty() {
        tools::configured(&catalog).into_iter().map(String::from).collect()
    } else {
        wanted.to_vec()
    };
    let width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
    for name in &names {
        let tool = tools::get(&catalog, name)?;
        if which_harness(&tool).is_none() {
            println!("{}", status_line(tool.name, width, "-", "not installed"));
            continue;
        }
        match tool.status() {
            Ok(status) => {
                let provider = status.provider.as_deref().unwrap_or("unrecognised");
                println!("{}", status_line(tool.name, width, provider, &status.detail));
            }
            Err(error) => println!("{}", status_line(tool.name, width, "error", &error.0)),
        }
    }
    Ok(0)
}

fn cmd_use(global: &Global, tool: &str, provider: Option<&str>, model: Option<&str>) -> Result<i32> {
    let catalog = global.catalog()?;
    let tool = tools::get(&catalog, tool)?;
    if model.is_some() && provider.is_none_or(|p| p == "status") {
        bail!("--model needs a provider");
    }
    match provider {
        None | Some("status") => cmd_status(global, &[tool.name.to_string()]),
        Some(name) => {
            let provider = tool.resolve(name)?;
            match model {
                Some(model) => {
                    catalog::set_model_override(tool.name, &provider, Some(model))?;
                    // Reload so the switch writes the model just picked.
                    let fresh = Catalog::load(global.catalog.as_deref())?;
                    let fresh_tool = tools::get(&fresh, tool.name)?;
                    println!("{}", fresh_tool.set(&provider)?);
                }
                None => println!("{}", tool.set(&provider)?),
            }
            Ok(0)
        }
    }
}

fn cmd_models(global: &Global, words: &[String], json: bool, live: bool, refresh: bool) -> Result<i32> {
    let catalog = global.catalog()?;
    let names: Vec<String> = match words.first() {
        Some(name) => vec![canonical_name(name).to_string()],
        None => tools::configured(&catalog).iter().map(|s| s.to_string()).collect(),
    };
    let mut tree = serde_json::Map::new();
    for name in names {
        let tool = tools::get(&catalog, &name)?;
        let current = which_harness(&tool).and_then(|_| tool.status().ok()).and_then(|s| s.provider);
        let mut links = serde_json::Map::new();
        if !json {
            println!("{name}");
        }
        for (provider, _) in catalog.tool_providers(&name)? {
            if let Some(wanted) = words.get(1) {
                let matches = wanted == provider || tool.resolve(wanted).ok().as_deref() == Some(provider);
                if !matches {
                    continue;
                }
            }
            let model = model_of_spec(tool.provider_spec(provider)?);
            let (options, source, error) = if live {
                crate::models::options_or_catalog(&catalog, &name, provider, refresh)
            } else {
                (tools::model_options(&catalog, &name, provider), "catalog", None)
            };
            links.insert(
                provider.clone(),
                json!({
                    "model": model,
                    "current": current.as_deref() == Some(provider.as_str()),
                    "source": source,
                    "error": error,
                    "options": options
                        .iter()
                        .map(|o| json!({"id": o.id, "label": o.label}))
                        .collect::<Vec<_>>(),
                }),
            );
            if !json {
                let flag = if current.as_deref() == Some(provider.as_str()) { "  (current)" } else { "" };
                println!("  {provider:<10} {model}{flag}");
                if !options.is_empty() {
                    let note = match (source, error.as_deref()) {
                        ("live", _) => "  [live]".to_string(),
                        ("cache", _) => "  [cached]".to_string(),
                        (_, Some(reason)) => format!("  [catalog: {reason}]"),
                        _ => String::new(),
                    };
                    if options.len() <= 8 {
                        let ids: Vec<&str> = options.iter().map(|o| o.id.as_str()).collect();
                        println!("  {:<10} {}{note}", "", ids.join(", "));
                    } else {
                        println!("  {:<10} {} models{note}", "", options.len());
                        for option in &options {
                            println!("  {:<10}   {}", "", option.id);
                        }
                    }
                }
            }
        }
        tree.insert(name, Value::Object(links));
    }
    if json {
        println!("{}", crate::files::to_json_indent(&Value::Object(tree), 2));
    }
    Ok(0)
}

fn cmd_model(global: &Global, tool: &str, provider: &str, model: Option<&str>, reset: bool) -> Result<i32> {
    if model.is_some() && reset {
        bail!("pick a model or --reset, not both");
    }
    let catalog = global.catalog()?;
    let tool = tools::get(&catalog, tool)?;
    let provider = tool.resolve(provider)?;
    let options = tools::model_options(&catalog, tool.name, &provider);
    let current = model_of_spec(tool.provider_spec(&provider)?);
    if model.is_none() && !reset {
        println!("{} → {provider}", tool.label());
        println!("  model    {current}");
        if options.is_empty() {
            println!("  options  none known for this provider yet");
        } else {
            for option in options {
                let mark = if option.id == current { "*" } else { " " };
                println!("  {mark} {}", option.id);
            }
        }
        return Ok(0);
    }

    catalog::set_model_override(tool.name, &provider, model)?;
    // Reload, then re-apply when this is the harness's current link, so the
    // pick takes effect now rather than at the next switch.
    let fresh = Catalog::load(global.catalog.as_deref())?;
    let fresh_tool = tools::get(&fresh, tool.name)?;
    let active = fresh_tool.status().ok().and_then(|s| s.provider).as_deref() == Some(provider.as_str());
    if active {
        fresh_tool.set(&provider)?;
    }
    match model {
        Some(model) => {
            let listed = options.is_empty() || options.iter().any(|o| o.id == model);
            let note = if listed { "" } else { " (not in the catalog list)" };
            let applied = if active { " (applied)" } else { "" };
            println!("{}: {provider}: model {model}{note}{applied}", tool.label());
        }
        None => {
            let applied = if active { " (applied)" } else { "" };
            println!("{}: {provider}: model back to the catalog default{applied}", tool.label());
        }
    }
    Ok(0)
}

fn cmd_effort(global: &Global, tool: &str, provider: &str, effort: Option<&str>, reset: bool) -> Result<i32> {
    if effort.is_some() && reset {
        bail!("pick an effort level or --reset, not both");
    }
    let catalog = global.catalog()?;
    let tool = tools::get(&catalog, tool)?;
    let provider = tool.resolve(provider)?;
    let current = catalog::effort_of(tool.provider_spec(&provider)?);
    if effort.is_none() && !reset {
        println!("{} → {provider}", tool.label());
        println!("  effort   {}", current.as_deref().unwrap_or("default"));
        println!("  options  {}", catalog::EFFORT_LEVELS.join(", "));
        return Ok(0);
    }

    catalog::set_effort_override(tool.name, &provider, effort)?;
    let fresh = Catalog::load(global.catalog.as_deref())?;
    let fresh_tool = tools::get(&fresh, tool.name)?;
    let active = fresh_tool.status().ok().and_then(|s| s.provider).as_deref() == Some(provider.as_str());
    if active {
        if effort.is_none() {
            fresh_tool.clear_effort()?;
        }
        fresh_tool.set(&provider)?;
    }
    match effort {
        Some(level) => {
            let applied = if active { " (applied)" } else { "" };
            println!("{}: {provider}: effort {level}{applied}", tool.label());
        }
        None => {
            let applied = if active { " (applied)" } else { "" };
            println!("{}: {provider}: effort back to default{applied}", tool.label());
        }
    }
    Ok(0)
}

fn cmd_run(global: &Global, tool: &str, rest: &[String], print: bool) -> Result<i32> {
    let catalog = global.catalog()?;
    let tool = tools::get(&catalog, tool)?;
    let (head, mut passthrough) = match rest.split_first() {
        None => (None, Vec::new()),
        Some((head, tail)) if head == "--" => (None, tail.to_vec()),
        Some((head, tail)) => {
            let tail = if tail.first().map(String::as_str) == Some("--") { &tail[1..] } else { tail };
            (Some(head.clone()), tail.to_vec())
        }
    };
    let provider = match head.as_deref() {
        None | Some("default") | Some("-") => None,
        Some(name) => match tool.resolve(name) {
            Ok(provider) => Some(provider),
            Err(_) => {
                // Not a provider name: it belongs to the tool.
                passthrough.insert(0, name.to_string());
                None
            }
        },
    };
    let launch = tool.launch(provider.as_deref(), &passthrough, None)?;
    if print {
        // What the launch would exec: argv, plus the variables it sets or
        // removes relative to this process's environment (for tests).
        let inherited = process_env();
        let mut env: Vec<(&String, &String)> =
            launch.env.iter().filter(|(k, v)| inherited.get(*k) != Some(*v)).collect();
        env.sort();
        let mut unset: Vec<&String> = inherited.keys().filter(|k| !launch.env.contains_key(*k)).collect();
        unset.sort();
        let env: serde_json::Map<String, Value> =
            env.into_iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        let report = json!({"argv": launch.argv, "env": env, "unset": unset});
        println!("{}", crate::files::to_json_indent(&report, 2));
        return Ok(0);
    }
    if launch.keep_alive
        && tool.name == "antigravity"
        && passthrough.first().map(String::as_str) == Some("acp")
    {
        // ACP model discovery only knows agy's built-in Gemini models; proxy
        // it so a bridged mode shows and selects its catalog models.
        let active = match provider {
            Some(provider) => provider,
            None => tool.status()?.provider.unwrap_or_else(|| "go".into()),
        };
        let choices = tools::antigravity_bridge_choices(&catalog, &active);
        let default = tools::antigravity_bridge_default(&catalog, &active).unwrap_or_default();
        return crate::antigravity_acp::run(&launch.argv, &launch.env, choices, default);
    }
    let mut command = Command::new(&launch.argv[0]);
    command.args(&launch.argv[1..]).env_clear().envs(&launch.env);
    if launch.keep_alive {
        // A bridge runs in this process; exec would take it down with us.
        match command.status() {
            Ok(status) => std::process::exit(status.code().unwrap_or(1)),
            Err(error) => bail!("cannot run {}: {error}", launch.argv[0]),
        }
    }
    let error = sys::exec(&mut command);
    bail!("cannot run {}: {error}", launch.argv[0])
}

const KEY_ACTIONS: [&str; 4] = ["get", "set", "remove", "list"];

fn cmd_key(global: &Global, words: &[String]) -> Result<i32> {
    let catalog = global.catalog()?;
    let mut words = words.to_vec();
    let action = if words.first().is_some_and(|w| KEY_ACTIONS.contains(&w.as_str())) {
        words.remove(0)
    } else {
        "get".into()
    };
    if action == "list" {
        let env = process_env();
        for name in catalog.credentials().keys() {
            let (key, tried) = credentials::resolve(&catalog, name, &env)?;
            let place = match key {
                Some(_) => format!("from {}", tried.last().cloned().unwrap_or_default()),
                None => "missing".into(),
            };
            println!("{name:<14} {place}");
        }
        return Ok(0);
    }
    let [name] = words.as_slice() else { bail!("usage: plugpanel key {action} <credential>") };
    if !catalog.credentials().contains_key(name) {
        let known: Vec<&str> = catalog.credentials().keys().map(String::as_str).collect();
        bail!("unknown credential '{name}' (known: {})", known.join(", "));
    }
    match action.as_str() {
        "get" => {
            let key = credentials::require(&catalog, name, &process_env())?;
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{key}");
        }
        "set" => {
            let value = if std::io::stdin().is_terminal() {
                sys::read_hidden(&format!("{name} key (input hidden): "))
                    .map_err(|e| Error(format!("cannot read the key: {e}")))?
            } else {
                let mut text = String::new();
                std::io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|e| Error(format!("cannot read stdin: {e}")))?;
                text
            };
            println!("saved {name} key in {}", keystore::put(name, &value)?);
        }
        _ => {
            if keystore::remove(name)? {
                println!("removed {name} key from {}", keystore::describe());
            } else {
                println!("no {name} key saved in {}", keystore::describe());
            }
        }
    }
    Ok(0)
}

fn cmd_login(global: &Global, tool: &str) -> Result<i32> {
    let catalog = global.catalog()?;
    let tool = tools::get(&catalog, canonical_name(tool))?;
    let Some(argv) = tool.login_argv() else {
        bail!("{} has no login command in the catalog (or is not installed)", tool.name);
    };
    let error = sys::exec(Command::new(&argv[0]).args(&argv[1..]));
    bail!("cannot run {}: {error}", argv[0])
}

fn cmd_providers(global: &Global, wanted: &[String]) -> Result<i32> {
    let catalog = global.catalog()?;
    let names: Vec<String> = if wanted.is_empty() {
        tools::configured(&catalog).into_iter().map(String::from).collect()
    } else {
        wanted.iter().map(|t| canonical_name(t).to_string()).collect()
    };
    for name in names {
        let tool = tools::get(&catalog, &name)?;
        println!("{}:", tool.name);
        for (provider, spec) in catalog.tool_providers(tool.name)? {
            let meta = catalog.provider(provider);
            let model = model_of(spec);
            let aliases: Vec<&str> = meta
                .get("aliases")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let sub = if tool.spec.get("subscription").and_then(Value::as_str) == Some(provider) {
                " (subscription)"
            } else {
                ""
            };
            let aliases =
                if aliases.is_empty() { String::new() } else { format!("  aliases: {}", aliases.join(", ")) };
            println!("  {provider:<12} {model}{sub}{aliases}");
        }
    }
    Ok(0)
}

/// A provider's model as the listings show it.
pub fn model_of(spec: &Value) -> String {
    match spec.as_object() {
        Some(spec) => model_of_spec(spec),
        None => "tool default".into(),
    }
}

pub fn model_of_spec(spec: &serde_json::Map<String, Value>) -> String {
    if let Some(model) = spec.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()) {
        return model.to_string();
    }
    spec.get("env")
        .and_then(|e| e.get("ANTHROPIC_DEFAULT_SONNET_MODEL"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or("tool default")
        .to_string()
}

fn cmd_catalog(global: &Global, path: bool) -> Result<i32> {
    let catalog = global.catalog()?;
    if path {
        println!("{}", user_catalog_path().display());
        return Ok(0);
    }
    println!("{}", crate::files::to_json_indent(&Value::Object(catalog.data.clone()), 2));
    eprintln!("# sources: {}", catalog.sources.join(", "));
    Ok(0)
}

fn cmd_init(global: &Global, force: bool) -> Result<i32> {
    let path = global.catalog.clone().unwrap_or_else(user_catalog_path);
    if path.exists() && !force {
        println!("{} already exists (use --force to overwrite)", path.display());
        return Ok(1);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error(format!("cannot create {}: {e}", parent.display())))?;
    }
    std::fs::write(&path, STARTER_CATALOG)
        .map_err(|e| Error(format!("cannot write {}: {e}", path.display())))?;
    println!("wrote {}", path.display());
    Ok(0)
}

fn cmd_doctor(global: &Global) -> Result<i32> {
    let catalog = global.catalog()?;
    let env = process_env();
    let mut problems = 0;
    println!("catalog: {}", catalog.sources.join(", "));
    for path in &catalog.missing {
        println!("  problem  included catalog not found: {path}");
        problems += 1;
    }
    println!("plugpanel command in configs: {}", tools::self_command(&catalog).join(" "));
    println!("credentials:");
    for name in catalog.credentials().keys() {
        let (key, tried) = credentials::resolve(&catalog, name, &env)?;
        match key {
            Some(_) => println!("  ok       {name} (from {})", tried.last().cloned().unwrap_or_default()),
            None => println!("  missing  {name} (tried: {})", tried.join("; ")),
        }
    }
    println!("tools:");
    for name in tools::configured(&catalog) {
        let tool = tools::get(&catalog, name)?;
        let Some(binary) = which_harness(&tool) else {
            println!("  -        {name}: not installed");
            continue;
        };
        match tool.status() {
            Ok(status) => {
                let provider = status.provider.clone().unwrap_or_else(|| "unrecognised".into());
                println!("  ok       {name}: {provider} ({})", status.detail);
                println!("           binary {binary}, config {}", tool.config_path().display());
                if let Some(provider) = &status.provider {
                    if let Some(credential) = catalog.credential_for(name, provider) {
                        if credentials::resolve(&catalog, &credential, &env)?.0.is_none() {
                            println!("  problem  {name} uses {provider} but '{credential}' has no key");
                            problems += 1;
                        }
                    }
                }
            }
            Err(error) => {
                println!("  problem  {name}: {error}");
                problems += 1;
            }
        }
    }
    Ok(if problems > 0 { 1 } else { 0 })
}

fn cmd_install_shims(
    global: &Global,
    directory: &str,
    wanted: &[String],
    wrap: bool,
    force: bool,
    command: Option<String>,
) -> Result<i32> {
    let catalog = global.catalog()?;
    let directory = expand(directory);
    let wanted: Vec<String> = wanted.iter().map(|t| canonical_name(t).to_string()).collect();
    let command = command.map(|c| shell_split(&c));
    let written = shims::install(&catalog, &directory, &wanted, wrap, force, command)?;
    println!("installed {} commands in {}:", written.len(), directory.display());
    let names: Vec<String> =
        written.iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
    println!("  {}", names.join(" "));
    let on_path = std::env::var("PATH")
        .unwrap_or_default()
        .split(sys::PATH_SEPARATOR)
        .any(|d| d == directory.to_string_lossy());
    if !on_path {
        println!("note: {} is not on PATH", directory.display());
    }
    Ok(0)
}
