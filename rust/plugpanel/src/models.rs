//! Live model discovery: what a provider's own `/models` endpoint serves.
//!
//! The catalog's lists are curated guesses; this asks the provider. Results
//! are cached for an hour under `$XDG_CACHE_HOME/plugpanel/models/`, so the
//! routing page stays instant and a provider is not polled on every render.
//! Only the provider's key is sent, only to the URL the catalog names, and
//! only over HTTPS (plain HTTP is allowed for loopback, for tests and
//! self-hosted endpoints).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::catalog::Catalog;
use crate::credentials;
use crate::files::{atomic_write, read_text, to_json_indent};
use crate::tools::{self, ModelOption};
use crate::util::{expand, process_env};
use crate::{bail, Error, Result};

/// How long a provider's answer is reused before asking again.
const TTL: u64 = 60 * 60;
const TIMEOUT_SECS: u64 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveModel {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveList {
    pub models: Vec<LiveModel>,
    /// The answer came from the on-disk cache, not a request just now.
    pub cached: bool,
}

/// The models one link can pick, as the provider serves them, rendered in
/// the harness's own spelling.
pub fn options(catalog: &Catalog, tool: &str, provider: &str, refresh: bool) -> Result<LiveList> {
    let live = live_models(catalog, provider, refresh)?;
    let models = live
        .models
        .iter()
        .map(|model| LiveModel {
            id: tools::render_model_id(catalog, tool, provider, &model.id),
            name: model.name.clone(),
        })
        .collect();
    Ok(LiveList { models, cached: live.cached })
}

/// Raw ids and names, from the provider's `/models` endpoint (or the cache).
pub fn live_models(catalog: &Catalog, provider: &str, refresh: bool) -> Result<LiveList> {
    let spec = catalog.provider(provider);
    let url = spec
        .get("models_url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| Error(format!("{provider}: no model list endpoint in the catalog")))?;
    if !is_allowed_url(url) {
        bail!("{provider}: models_url must be https (plain HTTP only for loopback)");
    }
    let path = cache_path(provider);
    if !refresh {
        if let Some(models) = read_cache(&path, url) {
            return Ok(LiveList { models, cached: true });
        }
    }

    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(TIMEOUT_SECS)).build();
    let mut request = agent.get(url).set("Accept", "application/json");
    if spec.get("models_auth").and_then(Value::as_str) == Some("bearer") {
        let credential = spec
            .get("credential")
            .and_then(Value::as_str)
            .ok_or_else(|| Error(format!("{provider}: no credential for its model list")))?;
        let (key, tried) = credentials::resolve(catalog, credential, &process_env())?;
        let Some(key) = key else {
            bail!("{provider}: no {credential} key found (tried {})", tried.join("; "));
        };
        request = request.set("Authorization", &format!("Bearer {key}"));
    }
    let response = match request.call() {
        Ok(response) => response,
        Err(ureq::Error::Status(code, _)) => {
            bail!("{provider}: model list endpoint answered HTTP {code}")
        }
        Err(error) => bail!("{provider}: model list request failed: {error}"),
    };
    let body =
        response.into_string().map_err(|e| Error(format!("{provider}: could not read model list: {e}")))?;
    let models = parse_models(&body)?;
    let _ = write_cache(&path, url, &models);
    Ok(LiveList { models, cached: false })
}

/// Convenience for the CLI and the routing page: the live list, or the
/// catalog's when the provider cannot answer, with the reason.
pub fn options_or_catalog(
    catalog: &Catalog,
    tool: &str,
    provider: &str,
    refresh: bool,
) -> (Vec<ModelOption>, &'static str, Option<String>) {
    match options(catalog, tool, provider, refresh) {
        Ok(live) => {
            let source = if live.cached { "cache" } else { "live" };
            let options = live.models.into_iter().map(|m| ModelOption { id: m.id, label: m.name }).collect();
            (options, source, None)
        }
        Err(error) => (tools::model_options(catalog, tool, provider), "catalog", Some(error.0)),
    }
}

fn is_allowed_url(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://127.0.0.1:")
        || url.starts_with("http://localhost:")
        || url.starts_with("http://[::1]:")
}

fn cache_path(provider: &str) -> PathBuf {
    let base = std::env::var("XDG_CACHE_HOME").ok().filter(|v| !v.is_empty());
    expand(base.unwrap_or_else(|| "~/.cache".into()))
        .join("plugpanel")
        .join("models")
        .join(format!("{}.json", provider.replace(['/', '\\'], "_")))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs()).unwrap_or(0)
}

fn read_cache(path: &Path, url: &str) -> Option<Vec<LiveModel>> {
    let value: Value = serde_json::from_str(&read_text(path).ok()?).ok()?;
    if value.get("url").and_then(Value::as_str) != Some(url) {
        return None;
    }
    let fetched = value.get("fetched").and_then(Value::as_u64)?;
    if now().saturating_sub(fetched) > TTL {
        return None;
    }
    let models: Vec<LiveModel> = value
        .get("models")?
        .as_array()?
        .iter()
        .filter_map(|entry| {
            let id = entry.get("id")?.as_str()?.to_string();
            let name = entry.get("name").and_then(Value::as_str).unwrap_or(&id).to_string();
            Some(LiveModel { id, name })
        })
        .collect();
    (!models.is_empty()).then_some(models)
}

fn write_cache(path: &Path, url: &str, models: &[LiveModel]) -> Result<()> {
    let data = json!({
        "url": url,
        "fetched": now(),
        "models": models.iter().map(|m| json!({"id": m.id, "name": m.name})).collect::<Vec<_>>(),
    });
    // A cache write is never worth failing a command over.
    atomic_write(path, &to_json_indent(&data, 2))
}

/// Model pickers are for chat models: drop embeddings, image/audio/video
/// generators and OpenRouter's `:batch` variants (same model, batch API).
fn is_chat_model(id: &str, entry: &Value) -> bool {
    // OpenCode lists every modality together and tags each entry's `type`.
    // Other providers omit `type` or use it for the entry kind ("model").
    if let Some(kind) = entry.get("type").and_then(Value::as_str) {
        const NOT_CHAT_TYPES: [&str; 9] = [
            "decision",
            "embedding",
            "image",
            "video",
            "transcription",
            "speech",
            "realtime",
            "audio",
            "moderation",
        ];
        if NOT_CHAT_TYPES.iter().any(|kind_name| kind.eq_ignore_ascii_case(kind_name)) {
            return false;
        }
    }
    // OpenRouter describes outputs; use it when present.
    if let Some(architecture) = entry.get("architecture") {
        if let Some(outputs) = architecture.get("output_modalities").and_then(Value::as_array) {
            let text = outputs.iter().any(|m| m.as_str().is_some_and(|m| m.contains("text")));
            if !text {
                return false;
            }
        } else if let Some(modality) = architecture.get("modality").and_then(Value::as_str) {
            let output = modality.rsplit("->").next().unwrap_or(modality);
            if !output.contains("text") {
                return false;
            }
        }
    }
    if id.ends_with(":batch") {
        return false;
    }
    let id = id.to_ascii_lowercase();
    const NOT_CHAT: [&str; 14] = [
        "embed",
        "whisper",
        "tts",
        "dall-e",
        "nano-banana",
        "lyria",
        "sora",
        "veo",
        "stable-diffusion",
        "flux-",
        "midjourney",
        "-image",
        "audio",
        "moderation",
    ];
    !NOT_CHAT.iter().any(|needle| id.contains(needle))
}

/// OpenAI-style `{"data":[...]}` (OpenRouter, OpenCode Go and API), Anthropic's
/// `{"data":[...]}`, or a bare array. `id`/`slug` is the model, `name` or
/// `display_name` the human label.
fn parse_models(body: &str) -> Result<Vec<LiveModel>> {
    let value: Value =
        serde_json::from_str(body).map_err(|e| Error(format!("model list is not JSON: {e}")))?;
    let entries = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
        .or_else(|| value.as_array())
        .ok_or_else(|| Error("model list has no data array".into()))?;
    let mut models: Vec<LiveModel> = Vec::new();
    for entry in entries {
        let (id, name) = match entry {
            Value::String(id) => (id.as_str(), id.as_str()),
            Value::Object(spec) => {
                let Some(id) = spec.get("id").or_else(|| spec.get("slug")).and_then(Value::as_str) else {
                    continue;
                };
                let name = spec
                    .get("name")
                    .or_else(|| spec.get("display_name"))
                    .and_then(Value::as_str)
                    .unwrap_or(id);
                (id, name)
            }
            _ => continue,
        };
        if id.is_empty() || !is_chat_model(id, entry) || models.iter().any(|model| model.id == id) {
            continue;
        }
        models.push(LiveModel { id: id.to_string(), name: name.to_string() });
    }
    if models.is_empty() {
        bail!("model list is empty");
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_anthropic_and_bare_lists() {
        let openai = r#"{"data":[{"id":"a","name":"A"},{"id":"b"}]}"#;
        assert_eq!(
            parse_models(openai).unwrap(),
            [LiveModel { id: "a".into(), name: "A".into() }, LiveModel { id: "b".into(), name: "b".into() }]
        );
        let anthropic = r#"{"data":[{"id":"claude-x","display_name":"Claude X"}]}"#;
        assert_eq!(parse_models(anthropic).unwrap()[0].name, "Claude X");
        let bare = r#"["a", {"slug":"b","name":"B"}]"#;
        assert_eq!(parse_models(bare).unwrap().len(), 2);
        // Embeddings, batch endpoints and image models are not picker material.
        let mixed = r#"{"data":[
            {"id":"chat"},
            {"id":"text-embedding-3-small"},
            {"id":"x:batch"},
            {"id":"google/nano-banana"},
            {"id":"img","architecture":{"output_modalities":["image"]}},
            {"id":"vl","architecture":{"output_modalities":["text"]}}
        ]}"#;
        let ids: Vec<String> = parse_models(mixed).unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["chat", "vl"]);
        // OpenCode tags chat and non-chat entries with `type` in one list.
        let typed = r#"{"data":[
            {"id":"claude-sonnet-5-5","type":"chat"},
            {"id":"text-embedding-3-small","type":"embedding"},
            {"id":"veo-3.1","type":"video"},
            {"id":"gpt-image-2.5","type":"image"},
            {"id":"jev-1.13","type":"decision"},
            {"id":"whisper-large-v3","type":"transcription"},
            {"id":"grok-voice-tts-1.0","type":"speech"},
            {"id":"gpt-live-1","type":"realtime"},
            {"id":"legacy-chat","type":"model"}
        ]}"#;
        let ids: Vec<String> = parse_models(typed).unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["claude-sonnet-5-5", "legacy-chat"]);
        assert!(parse_models(r#"{"data":[]}"#).is_err());
    }

    #[test]
    fn only_https_or_loopback_is_allowed() {
        assert!(is_allowed_url("https://opencode.ai/zen/go/v1/models"));
        assert!(is_allowed_url("http://127.0.0.1:8080/models"));
        assert!(!is_allowed_url("http://example.com/models"));
    }
}
