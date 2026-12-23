//! ACP proxy for Antigravity in the bridged OpenCode Go and API modes.
//!
//! `agy acp` only advertises and accepts its built-in Gemini models, even
//! when `settings.json` defines custom models, and in Gemini API-key mode it
//! does not offer the `auto` permission mode Orca calls "Approve for me". In
//! bridge modes plugpanel sits between the client and agy:
//!
//! - `session/new`/`load`/`resume` present the bridged provider's catalog
//!   models with their labels, and translate a picked model into one of agy's
//!   built-in "carrier" model families; `gemini_bridge` maps that carrier back
//!   to the picked model by its index in the same catalog list.
//! - The mode picker gains an `auto` option ("Approve for me"); choosing it
//!   switches agy to `accept-edits` and the proxy answers agy's remaining
//!   permission requests with the allow option itself, so no approval prompts
//!   appear.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};

use crate::tools::ModelOption;
use crate::util::Env;
use crate::{Error, Result};

/// agy's built-in model families, in the order used to carry bridged models.
/// A model at index `i` is selected in agy as `CARRIERS[i % len]`; the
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
    permission_mode: Option<String>,
}

struct State {
    choices: Vec<Choice>,
    default: String,
    selected: HashMap<String, String>,
    permission_modes: HashMap<String, String>,
    pending: HashMap<String, Pending>,
}

impl State {
    fn selected(&self, session: &str) -> String {
        self.selected.get(session).cloned().unwrap_or_else(|| self.default.clone())
    }

    /// The catalog model for an id coming from the client: a known slug
    /// stays, a carrier/Gemini id maps back to the model at its index, and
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

    /// Keep only non-model config options, then add the `auto` permission
    /// choice to the mode select and report it as current when the client
    /// picked it (agy itself was switched to `accept-edits`).
    fn rewrite_config_options(&self, options: &mut Vec<Value>, session: Option<&str>) {
        options.retain(|option| {
            let id = option.get("id").and_then(Value::as_str).unwrap_or("");
            let category = option.get("category").and_then(Value::as_str).unwrap_or("");
            id != "model" && id != "thought_level" && category != "model" && category != "thought_level"
        });
        let permission = session.and_then(|session| self.permission_modes.get(session)).map(String::as_str);
        for option in options.iter_mut() {
            let Some(object) = option.as_object_mut() else { continue };
            let id = object.get("id").and_then(Value::as_str).unwrap_or("");
            let category = object.get("category").and_then(Value::as_str).unwrap_or("");
            if id != "mode" && category != "mode" {
                continue;
            }
            if let Some(list) = object.get_mut("options").and_then(Value::as_array_mut) {
                if !list.iter().any(|item| item.get("value").and_then(Value::as_str) == Some("auto")) {
                    list.push(json!({
                        "value": "auto",
                        "name": "Approve for me",
                        "description": "Reviews approval requests for you",
                    }));
                }
            }
            if permission == Some("auto") {
                object.insert("currentValue".into(), Value::String("auto".into()));
            }
        }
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
            self.rewrite_config_options(options, Some(session));
        }
        if let Some(modes) = result.get_mut("modes").and_then(Value::as_object_mut) {
            if let Some(available) = modes.get_mut("availableModes").and_then(Value::as_array_mut) {
                if !available.iter().any(|mode| mode.get("id").and_then(Value::as_str) == Some("auto")) {
                    available.push(json!({
                        "id": "auto",
                        "name": "Approve for me",
                        "description": "Reviews approval requests for you",
                    }));
                }
            }
            if self.permission_modes.get(session).map(String::as_str) == Some("auto") {
                modes.insert("currentModeId".into(), Value::String("auto".into()));
            }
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
                    state
                        .pending
                        .insert(id, Pending { method, session, model: Some(slug), permission_mode: None });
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
                    state
                        .pending
                        .insert(id, Pending { method, session, model: Some(slug), permission_mode: None });
                }
                changed = true;
            }
        } else if method == "session/set_config_option"
            && params.get("configId").and_then(Value::as_str) == Some("mode")
        {
            if let Some(mode) = params.get("value").and_then(Value::as_str).map(String::from) {
                if mode == "auto" {
                    params.insert("value".into(), Value::String("accept-edits".into()));
                    changed = true;
                }
                if let Some(id) = id {
                    state
                        .pending
                        .insert(id, Pending { method, session, model: None, permission_mode: Some(mode) });
                }
            }
        } else if method == "session/set_mode" {
            if let Some(mode) = params.get("modeId").and_then(Value::as_str).map(String::from) {
                if mode == "auto" {
                    params.insert("modeId".into(), Value::String("accept-edits".into()));
                    changed = true;
                }
                if let Some(id) = id {
                    state
                        .pending
                        .insert(id, Pending { method, session, model: None, permission_mode: Some(mode) });
                }
            }
        } else if matches!(method.as_str(), "session/new" | "session/load" | "session/resume") {
            if let Some(id) = id {
                state
                    .pending
                    .insert(id, Pending { method, session: None, model: None, permission_mode: None });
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
            let mut session = pending.as_ref().and_then(|pending| pending.session.clone());
            if let Some(pending) = &pending {
                if matches!(pending.method.as_str(), "session/new" | "session/load" | "session/resume") {
                    if let Some(new_session) =
                        result.get("sessionId").and_then(Value::as_str).map(String::from)
                    {
                        state.selected.entry(new_session.clone()).or_insert_with(|| state.default.clone());
                        state.rewrite_session_result(&new_session, result);
                        session = Some(new_session);
                        changed = true;
                    }
                } else if result.is_object() {
                    if let (Some(pending_session), Some(model)) = (&pending.session, &pending.model) {
                        state.selected.insert(pending_session.clone(), model.clone());
                    }
                    if let (Some(pending_session), Some(mode)) = (&pending.session, &pending.permission_mode)
                    {
                        state.permission_modes.insert(pending_session.clone(), mode.clone());
                        session = Some(pending_session.clone());
                        changed = true;
                    }
                }
            }
            let session =
                session.or_else(|| result.get("sessionId").and_then(Value::as_str).map(String::from));
            if let Some(options) = result.get_mut("configOptions").and_then(Value::as_array_mut) {
                let had_mode =
                    options.iter().any(|option| option.get("id").and_then(Value::as_str) == Some("mode"));
                let before = options.len();
                state.rewrite_config_options(options, session.as_deref());
                if options.len() != before || had_mode {
                    changed = true;
                }
            }
        }
    } else if let Some(update) =
        object.get_mut("params").and_then(|params| params.get_mut("update")).and_then(Value::as_object_mut)
    {
        if let Some(options) = update.get_mut("configOptions").and_then(Value::as_array_mut) {
            let before = options.len();
            state.rewrite_config_options(options, None);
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

/// In Orca's "Approve for me" mode (auto), answer agy's permission requests
/// with the allow option directly instead of asking the client. Returns the
/// JSON-RPC reply line to send to agy when the request should be auto-approved.
fn auto_approve_permission(line: &str, state: &State) -> Option<String> {
    let value: Value = serde_json::from_str(line).ok()?;
    if value.get("method").and_then(Value::as_str) != Some("session/request_permission") {
        return None;
    }
    let id = value.get("id")?.clone();
    let params = value.get("params")?;
    let session = params.get("sessionId").and_then(Value::as_str)?;
    if state.permission_modes.get(session).map(String::as_str) != Some("auto") {
        return None;
    }
    let option = params
        .get("options")
        .and_then(Value::as_array)?
        .iter()
        .find(|option| option.get("kind").and_then(Value::as_str) == Some("allow_once"))?;
    let option_id = option.get("optionId")?.clone();
    Some(
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"outcome": {"outcome": "selected", "optionId": option_id}},
        })
        .to_string(),
    )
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
    let stdin = Arc::new(Mutex::new(stdin));
    let choices: Vec<Choice> =
        models.into_iter().map(|option| Choice { slug: option.id, label: option.label }).collect();
    let default = if default.is_empty() {
        choices.first().map(|choice| choice.slug.clone()).unwrap_or_default()
    } else {
        default
    };
    let state = Arc::new(Mutex::new(State {
        choices,
        default,
        selected: HashMap::new(),
        permission_modes: HashMap::new(),
        pending: HashMap::new(),
    }));
    let state_in = Arc::clone(&state);
    let stdin_in = Arc::clone(&stdin);
    let _input = thread::spawn(move || {
        let stdin_handle = std::io::stdin();
        let reader = BufReader::new(stdin_handle.lock());
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let rewritten = {
                let mut state = state_in.lock().unwrap();
                rewrite_request_line(&line, &mut state)
            };
            let mut writer = stdin_in.lock().unwrap();
            if writeln!(writer, "{rewritten}").and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
    });
    let state_out = Arc::clone(&state);
    let stdin_out = Arc::clone(&stdin);
    let output = thread::spawn(move || {
        let reader = BufReader::new(stdout);
        let stdout_handle = std::io::stdout();
        let mut writer = stdout_handle.lock();
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let (forward, auto_reply) = {
                let mut state = state_out.lock().unwrap();
                match auto_approve_permission(&line, &state) {
                    Some(reply) => (String::new(), Some(reply)),
                    None => (rewrite_response_line(&line, &mut state), None),
                }
            };
            if let Some(reply) = auto_reply {
                let mut child_writer = stdin_out.lock().unwrap();
                if writeln!(child_writer, "{reply}").and_then(|_| child_writer.flush()).is_err() {
                    break;
                }
                continue;
            }
            if writeln!(writer, "{forward}").and_then(|_| writer.flush()).is_err() {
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
            permission_modes: HashMap::new(),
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
        let response = r#"{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-3.1-pro-low","name":"Gemini 3.1 Pro (Low)"}],"currentModelId":"gemini-3.1-pro-low"},"configOptions":[{"id":"model","category":"model","type":"select","currentValue":"gemini-3.1-pro","options":[{"value":"gemini-3.1-pro","name":"Gemini 3.1 Pro"}]},{"id":"thought_level","category":"thought_level","type":"select","currentValue":"low","options":[]},{"id":"mode","category":"mode","type":"select","currentValue":"default","options":[{"value":"default","name":"Default"}]}]}}"#;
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
        assert!(options[0]["options"].as_array().unwrap().iter().any(|option| option["value"] == "auto"));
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

    #[test]
    fn offers_auto_permission_mode_and_translates_it() {
        let mut state = state();
        rewrite_request_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[]}}"#,
            &mut state,
        );
        let response = r#"{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s1","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"}]},"configOptions":[{"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"default","options":[{"value":"default","name":"Default"},{"value":"accept-edits","name":"Accept edits"}]}]}}"#;
        let rewritten = rewrite_response_line(response, &mut state);
        let value: Value = serde_json::from_str(&rewritten).unwrap();
        assert!(value["result"]["configOptions"][0]["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| option["value"] == "auto"));
        assert!(value["result"]["modes"]["availableModes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|mode| mode["id"] == "auto"));
        let request = r#"{"jsonrpc":"2.0","id":2,"method":"session/set_config_option","params":{"sessionId":"s1","configId":"mode","value":"auto"}}"#;
        let rewritten = rewrite_request_line(request, &mut state);
        let sent: Value = serde_json::from_str(&rewritten).unwrap();
        assert_eq!(sent["params"]["value"], "accept-edits");
        let response = r#"{"jsonrpc":"2.0","id":2,"result":{"configOptions":[{"id":"mode","category":"mode","type":"select","currentValue":"accept-edits","options":[{"value":"default","name":"Default"},{"value":"accept-edits","name":"Accept edits"}]}]}}"#;
        let rewritten = rewrite_response_line(response, &mut state);
        let value: Value = serde_json::from_str(&rewritten).unwrap();
        assert_eq!(value["result"]["configOptions"][0]["currentValue"], "auto");
        assert_eq!(state.permission_modes.get("s1").map(String::as_str), Some("auto"));
    }

    #[test]
    fn auto_mode_approves_permission_requests_itself() {
        let mut state = state();
        state.permission_modes.insert("s1".into(), "auto".into());
        let request = r#"{"jsonrpc":"2.0","method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"t1"},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]},"id":"1"}"#;
        let reply = auto_approve_permission(request, &state).unwrap();
        let value: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(value["id"], "1");
        assert_eq!(value["result"]["outcome"]["outcome"], "selected");
        assert_eq!(value["result"]["outcome"]["optionId"], "allow");
        state.permission_modes.insert("s1".into(), "default".into());
        assert!(auto_approve_permission(request, &state).is_none());
    }
}
