//! ACP model proxy for Antigravity in OpenCode Go mode.
//!
//! `agy acp` only advertises and accepts its built-in Gemini models, even
//! when `settings.json` defines custom models. Orca's Antigravity chat picks
//! its model from ACP discovery, so in Go mode plugpanel sits between the
//! client and agy: it presents the catalog's OpenCode Go models, translates a
//! picked Go model into one of agy's built-in "carrier" model families, and
//! `gemini_bridge` maps that carrier back to the picked Go model (by its index
//! in the same catalog list).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};

use crate::tools::ModelOption;
use crate::util::Env;
use crate::{Error, Result};

/// agy's built-in model families, in the order used to carry Go models.
/// A Go model at index `i` is selected in agy as `CARRIERS[i % len]`; the
/// bridge reverses the mapping. Eight families cover the catalog's Go list.
pub const CARRIERS: &[&str] = &[
    "gemini-4-neon",
    "gemini-4-carbon",
    "gemini-4-hydrogen",
    "gemini-4-argon",
    "gemini-3.8-flash",
    "gemini-3.7-flash",
    "gemini-3.6-flash",
    "gemini-3.1-pro",
];

pub fn carrier_for(index: usize) -> &'static str {
    CARRIERS[index % CARRIERS.len()]
}

/// The carrier index a Gemini model id belongs to, matching the family and
/// its effort/preview suffixes (`gemini-3.1-pro-preview` -> `gemini-3.1-pro`).
pub fn carrier_index(model: &str) -> Option<usize> {
    CARRIERS.iter().position(|carrier| {
        model == *carrier
            || model.strip_prefix(carrier).is_some_and(|rest| rest.starts_with('-') || rest.starts_with(':'))
    })
}

struct Choice {
    slug: String,
    label: String,
}

struct Pending {
    method: String,
    session: Option<String>,
    model: Option<String>,
}

struct State {
    choices: Vec<Choice>,
    default: String,
    selected: HashMap<String, String>,
    pending: HashMap<String, Pending>,
}

impl State {
    fn selected(&self, session: &str) -> String {
        self.selected.get(session).cloned().unwrap_or_else(|| self.default.clone())
    }

    /// The Go model for an id coming from the client: a known Go slug stays,
    /// a carrier/Gemini id maps back to the Go model at its index, and
    /// anything else falls back to the configured default.
    fn resolve_choice(&self, model: &str) -> String {
        if self.choices.iter().any(|choice| choice.slug == model) {
            return model.to_string();
        }
        if let Some(index) = carrier_index(model) {
            if let Some(choice) = self.choices.get(index) {
                return choice.slug.clone();
            }
        }
        self.default.clone()
    }

    fn carrier_for_slug(&self, slug: &str) -> &'static str {
        let index = self.choices.iter().position(|choice| choice.slug == slug).unwrap_or(0);
        carrier_for(index)
    }

    fn strip_model_options(&self, options: &mut Vec<Value>) {
        options.retain(|option| {
            let id = option.get("id").and_then(Value::as_str).unwrap_or("");
            let category = option.get("category").and_then(Value::as_str).unwrap_or("");
            id != "model" && id != "thought_level" && category != "model" && category != "thought_level"
        });
    }

    fn rewrite_session_result(&self, session: &str, result: &mut Value) {
        let selected = self.selected(session);
        if let Some(models) = result.get_mut("models").and_then(Value::as_object_mut) {
            let available: Vec<Value> = self
                .choices
                .iter()
                .map(|choice| json!({"modelId": choice.slug, "name": choice.label}))
                .collect();
            models.insert("availableModels".into(), Value::Array(available));
            models.insert("currentModelId".into(), Value::String(selected));
        }
        if let Some(options) = result.get_mut("configOptions").and_then(Value::as_array_mut) {
            self.strip_model_options(options);
        }
    }
}

fn rewrite_request_line(line: &str, state: &mut State) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(line) else { return line.to_string() };
    let Some(object) = value.as_object_mut() else { return line.to_string() };
    let Some(method) = object.get("method").and_then(Value::as_str).map(String::from) else {
        return line.to_string();
    };
    let id = object.get("id").cloned().map(|id| id.to_string());
    let mut changed = false;
    if let Some(params) = object.get_mut("params").and_then(Value::as_object_mut) {
        let session = params.get("sessionId").and_then(Value::as_str).map(String::from);
        if method == "session/set_model" {
            if let Some(model) = params.get("modelId").and_then(Value::as_str).map(String::from) {
                let slug = state.resolve_choice(&model);
                let carrier = state.carrier_for_slug(&slug);
                params.insert("modelId".into(), Value::String(carrier.to_string()));
                if let Some(id) = id {
                    state.pending.insert(id, Pending { method, session, model: Some(slug) });
                }
                changed = true;
            }
        } else if method == "session/set_config_option"
            && params.get("configId").and_then(Value::as_str) == Some("model")
        {
            if let Some(model) = params.get("value").and_then(Value::as_str).map(String::from) {
                let slug = state.resolve_choice(&model);
                let carrier = state.carrier_for_slug(&slug);
                params.insert("value".into(), Value::String(carrier.to_string()));
                if let Some(id) = id {
                    state.pending.insert(id, Pending { method, session, model: Some(slug) });
                }
                changed = true;
            }
        } else if matches!(method.as_str(), "session/new" | "session/load" | "session/resume") {
            if let Some(id) = id {
                state.pending.insert(id, Pending { method, session: None, model: None });
            }
        }
    }
    if changed {
        serde_json::to_string(&value).unwrap_or_else(|_| line.to_string())
    } else {
        line.to_string()
    }
}

fn rewrite_response_line(line: &str, state: &mut State) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(line) else { return line.to_string() };
    let Some(object) = value.as_object_mut() else { return line.to_string() };
    let mut changed = false;
    if let Some(id) = object.get("id").cloned() {
        let pending = state.pending.remove(&id.to_string());
        if let Some(result) = object.get_mut("result") {
            if let Some(pending) = &pending {
                if matches!(pending.method.as_str(), "session/new" | "session/load" | "session/resume") {
                    if let Some(session) = result.get("sessionId").and_then(Value::as_str).map(String::from) {
                        state.selected.entry(session.clone()).or_insert_with(|| state.default.clone());
                        state.rewrite_session_result(&session, result);
                        changed = true;
                    }
                } else if let (Some(session), Some(model)) = (&pending.session, &pending.model) {
                    if result.is_object() {
                        state.selected.insert(session.clone(), model.clone());
                    }
                }
            }
            if let Some(options) = result.get_mut("configOptions").and_then(Value::as_array_mut) {
                let before = options.len();
                state.strip_model_options(options);
                if options.len() != before {
                    changed = true;
                }
            }
        }
    } else if let Some(update) =
        object.get_mut("params").and_then(|params| params.get_mut("update")).and_then(Value::as_object_mut)
    {
        if let Some(options) = update.get_mut("configOptions").and_then(Value::as_array_mut) {
            let before = options.len();
            state.strip_model_options(options);
            if options.len() != before {
                changed = true;
            }
        }
    }
    if changed {
        serde_json::to_string(&value).unwrap_or_else(|_| line.to_string())
    } else {
        line.to_string()
    }
}

/// Spawn the real Antigravity ACP server and proxy its JSON-RPC over stdio,
/// presenting `models` (with `default` selected) to the ACP client.
pub fn run(argv: &[String], env: &Env, models: Vec<ModelOption>, default: String) -> Result<i32> {
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = command.spawn().map_err(|error| Error(format!("cannot run {}: {error}", argv[0])))?;
    let stdin = child.stdin.take().ok_or_else(|| Error("acp proxy: no child stdin".into()))?;
    let stdout = child.stdout.take().ok_or_else(|| Error("acp proxy: no child stdout".into()))?;
    let choices: Vec<Choice> =
        models.into_iter().map(|option| Choice { slug: option.id, label: option.label }).collect();
    let default = if default.is_empty() {
        choices.first().map(|choice| choice.slug.clone()).unwrap_or_default()
    } else {
        default
    };
    let state =
        Arc::new(Mutex::new(State { choices, default, selected: HashMap::new(), pending: HashMap::new() }));
    let state_in = Arc::clone(&state);
    let _input = thread::spawn(move || {
        let stdin_handle = std::io::stdin();
        let reader = BufReader::new(stdin_handle.lock());
        let mut writer = stdin;
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let rewritten = {
                let mut state = state_in.lock().unwrap();
                rewrite_request_line(&line, &mut state)
            };
            if writeln!(writer, "{rewritten}").and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
    });
    let state_out = Arc::clone(&state);
    let output = thread::spawn(move || {
        let reader = BufReader::new(stdout);
        let stdout_handle = std::io::stdout();
        let mut writer = stdout_handle.lock();
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let rewritten = {
                let mut state = state_out.lock().unwrap();
                rewrite_response_line(&line, &mut state)
            };
            if writeln!(writer, "{rewritten}").and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
    });
    let status = child.wait().map_err(|error| Error(format!("acp proxy: {error}")))?;
    let _ = output.join();
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State {
            choices: vec![
                Choice { slug: "deepseek-v4.1-flash".into(), label: "DeepSeek V4.1 Flash".into() },
                Choice { slug: "kimi-k3".into(), label: "Kimi K3".into() },
            ],
            default: "deepseek-v4.1-flash".into(),
            selected: HashMap::new(),
            pending: HashMap::new(),
        }
    }

    #[test]
    fn carrier_ids_match_families_and_suffixes() {
        assert_eq!(carrier_index("gemini-4-neon"), Some(0));
        assert_eq!(carrier_index("gemini-3.1-pro-preview"), Some(7));
        assert_eq!(carrier_index("deepseek-v4.1-flash"), None);
    }

    #[test]
    fn session_new_advertises_go_models_and_drops_gemini_picker() {
        let mut state = state();
        rewrite_request_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[]}}"#,
            &mut state,
        );
        let response = r#"{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-3.1-pro-low","name":"Gemini 3.1 Pro (Low)"}],"currentModelId":"gemini-3.1-pro-low"},"configOptions":[{"id":"model","category":"model","type":"select","currentValue":"gemini-3.1-pro","options":[{"value":"gemini-3.1-pro","name":"Gemini 3.1 Pro"}]},{"id":"thought_level","category":"thought_level","type":"select","currentValue":"low","options":[]},{"id":"mode","category":"mode","type":"select","currentValue":"default","options":[]}]}}"#;
        let rewritten = rewrite_response_line(response, &mut state);
        let value: Value = serde_json::from_str(&rewritten).unwrap();
        assert_eq!(
            value["result"]["models"]["availableModels"],
            json!([
                {"modelId":"deepseek-v4.1-flash","name":"DeepSeek V4.1 Flash"},
                {"modelId":"kimi-k3","name":"Kimi K3"}
            ])
        );
        assert_eq!(value["result"]["models"]["currentModelId"], "deepseek-v4.1-flash");
        let options = value["result"]["configOptions"].as_array().unwrap();
        assert_eq!(options.len(), 1);
        assert_eq!(options[0]["id"], "mode");
    }

    #[test]
    fn picking_a_go_model_sends_its_carrier_and_remembers_it() {
        let mut state = state();
        let request = r#"{"jsonrpc":"2.0","id":2,"method":"session/set_model","params":{"sessionId":"s1","modelId":"kimi-k3"}}"#;
        let rewritten = rewrite_request_line(request, &mut state);
        let value: Value = serde_json::from_str(&rewritten).unwrap();
        assert_eq!(value["params"]["modelId"], carrier_for(1));
        rewrite_response_line(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#, &mut state);
        assert_eq!(state.selected("s1"), "kimi-k3");
        assert_eq!(state.resolve_choice("gemini-4-carbon"), "kimi-k3");
    }

    #[test]
    fn config_option_model_picks_translate_to_a_carrier_family() {
        let mut state = state();
        let request = r#"{"jsonrpc":"2.0","id":3,"method":"session/set_config_option","params":{"sessionId":"s1","configId":"model","value":"kimi-k3"}}"#;
        let rewritten = rewrite_request_line(request, &mut state);
        let value: Value = serde_json::from_str(&rewritten).unwrap();
        assert_eq!(value["params"]["value"], carrier_for(1));
        rewrite_response_line(r#"{"jsonrpc":"2.0","id":3,"result":{}}"#, &mut state);
        assert_eq!(state.selected("s1"), "kimi-k3");
    }
}
