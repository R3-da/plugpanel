//! Loopback bridge between a Gemini-API client (Antigravity) and an OpenCode
//! Gemini-compatible endpoint (Go or pay-as-you-go Console API).
//!
//! Antigravity cannot send custom headers and OpenCode Go requires an
//! `x-opencode-session` header, so plugpanel runs this small proxy for the
//! length of one launch: it injects the session header, normalises
//! function-response turns to `role: "user"` (Go's translator rejects them on
//! a `model` turn), and streams the answer back unchanged. Console API uses a
//! Bearer token, so the bridge sends Authorization instead of x-goog-api-key
//! for providers that ask for it.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use crate::{Error, Result};

const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 64 * 1024 * 1024;

/// One bridge's upstream and session. With `credential`, the bridge resolves
/// that catalog credential on each request and replaces the client's
/// `x-goog-api-key` (a placeholder for Orca/IDE clients); without it the
/// client's key is forwarded as-is (plugpanel launches inject the real key).
pub struct Config {
    pub target: String,
    pub session: String,
    pub credential: Option<String>,
    /// Catalog provider whose Antigravity models and mapping this bridge serves.
    pub provider: String,
    /// Map built-in Gemini model ids to Antigravity's configured model.
    /// Orca's Antigravity chat discovers agy's built-in Gemini models and
    /// sends them regardless of custom models, so its default
    /// `gemini-3.1-pro-preview` must be redirected to a configured model.
    pub rewrite_gemini_models: bool,
}

/// Start a bridge for OpenCode Go on a random loopback port; returns the port.
pub fn start(target_base: &str, session: &str) -> Result<u16> {
    start_for("go", target_base, session)
}

/// Start a bridge for one bridged provider on a random loopback port.
pub fn start_for(provider: &str, target_base: &str, session: &str) -> Result<u16> {
    let config = Config {
        target: target_base.trim_end_matches('/').to_string(),
        session: session.to_string(),
        credential: None,
        provider: provider.to_string(),
        rewrite_gemini_models: true,
    };
    let listener = bind(0)?;
    let port = listener.local_addr().map_err(|error| Error(format!("gemini bridge: {error}")))?.port();
    let config = Arc::new(config);
    thread::spawn(move || accept_loop(listener, config));
    Ok(port)
}

/// Serve on `port` (0 picks a free one) until the process exits; `on_listen`
/// gets the bound port before the first request. Used by `plugpanel bridge`.
pub fn serve(port: u16, config: Config, on_listen: impl FnOnce(u16)) -> Result<()> {
    let listener = bind(port)?;
    let bound = listener.local_addr().map_err(|error| Error(format!("gemini bridge: {error}")))?.port();
    on_listen(bound);
    let config = Arc::new(config);
    accept_loop(listener, config);
    Ok(())
}

fn bind(port: u16) -> Result<TcpListener> {
    TcpListener::bind(("127.0.0.1", port))
        .map_err(|error| Error(format!("gemini bridge: cannot listen on 127.0.0.1:{port}: {error}")))
}

fn accept_loop(listener: TcpListener, config: Arc<Config>) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let config = Arc::clone(&config);
        thread::spawn(move || {
            let _ = handle(stream, &config);
        });
    }
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

fn handle(mut client: TcpStream, config: &Config) -> std::io::Result<()> {
    let Some(request) = read_request(&mut client) else { return Ok(()) };
    let path_only = request.path.split('?').next().unwrap_or("").trim_end_matches('/');
    if request.method == "GET" && path_only.ends_with("/models") {
        // Gemini clients (the Antigravity panel in Gemini.app, and ACP
        // discovery in some builds) ask the Gemini API endpoint for its model
        // list before showing the picker. Serve the catalog's bridged models
        // here instead of asking OpenCode (whose Gemini API has no such list).
        let body = model_list_body(&config.provider);
        return respond(&mut client, 200, "application/json", body.as_bytes());
    }
    if request.method != "POST" {
        return respond(&mut client, 404, "application/json", br#"{"error":{"message":"not found"}}"#);
    }
    let key = match &config.credential {
        Some(credential) => match resolve_credential(credential) {
            Ok(key) => key,
            Err(error) => {
                let body = serde_json::json!({"error": {"message": error.0}}).to_string();
                return respond(&mut client, 500, "application/json", body.as_bytes());
            }
        },
        None => match client_key(&request) {
            Some(key) => key,
            None => {
                return respond(
                    &mut client,
                    401,
                    "application/json",
                    br#"{"error":{"message":"missing x-goog-api-key"}}"#,
                );
            }
        },
    };
    let content_type = request.header("content-type").unwrap_or("application/json");
    let body = rewrite_body(&request.body);
    let path = if config.rewrite_gemini_models {
        rewrite_model_path(&config.provider, &request.path)
    } else {
        request.path.clone()
    };
    let url = format!("{}{}", config.target, path);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(600))
        .build();
    let mut upstream =
        agent.post(&url).set("content-type", content_type).set("x-opencode-session", &config.session);
    if provider_uses_bearer(&config.provider) {
        upstream = upstream.set("authorization", &format!("Bearer {key}"));
    } else {
        upstream = upstream.set("x-goog-api-key", &key);
    }
    let result = upstream.send_bytes(&body);
    match result {
        Ok(response) => stream_response(&mut client, response),
        Err(ureq::Error::Status(status, response)) => {
            let content_type = response.header("content-type").unwrap_or("application/json").to_string();
            let mut body = Vec::new();
            let _ = response.into_reader().take(MAX_BODY as u64).read_to_end(&mut body);
            respond(&mut client, status, &content_type, &body)
        }
        Err(error) => {
            let message = serde_json::json!({"error": {"message": format!("plugpanel bridge: {error}")}});
            respond(&mut client, 502, "application/json", message.to_string().as_bytes())
        }
    }
}

/// The key a Gemini client sent (Antigravity uses x-goog-api-key; other
/// clients may send an Authorization Bearer token).
fn client_key(request: &Request) -> Option<String> {
    if let Some(key) = request.header("x-goog-api-key").filter(|key| !key.is_empty()) {
        return Some(key.to_string());
    }
    let header = request.header("authorization")?;
    let (scheme, token) = header.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim().to_string()).filter(|key| !key.is_empty())
}

/// Whether a bridged provider authenticates its upstream with a Bearer token
/// (`bridge_auth = "bearer"` in the catalog) instead of x-goog-api-key.
fn provider_uses_bearer(provider: &str) -> bool {
    let Ok(catalog) = crate::catalog::Catalog::load(None) else { return false };
    let Ok(providers) = catalog.tool_providers("antigravity") else { return false };
    providers
        .get(provider)
        .and_then(Value::as_object)
        .and_then(|spec| spec.get("bridge_auth"))
        .and_then(Value::as_str)
        == Some("bearer")
}

/// A Gemini API `models` list carrying the catalog's bridged provider choices.
fn model_list_body(provider: &str) -> String {
    let catalog = crate::catalog::Catalog::load(None).ok();
    let choices: Vec<crate::tools::ModelOption> = catalog
        .as_ref()
        .map(|catalog| crate::tools::antigravity_bridge_choices(catalog, provider))
        .unwrap_or_default();
    let label = catalog
        .as_ref()
        .map(|catalog| catalog.provider(provider).get("label").and_then(Value::as_str).unwrap_or(provider))
        .unwrap_or(provider);
    let description = format!("{label} model");
    let models: Vec<Value> = choices
        .into_iter()
        .map(|choice| {
            json!({
                "name": format!("models/{}", choice.id),
                "displayName": choice.label,
                "description": description,
                "version": "001",
                "inputTokenLimit": 1048576,
                "outputTokenLimit": 65536,
                "supportedGenerationMethods": ["generateContent", "streamGenerateContent"],
                "thinking": true,
            })
        })
        .collect();
    json!({"models": models}).to_string()
}

fn resolve_credential(name: &str) -> Result<String> {
    let catalog = crate::catalog::Catalog::load(None)?;
    let (key, tried) = crate::credentials::resolve(&catalog, name, &crate::util::process_env())?;
    key.ok_or_else(|| Error(format!("bridge: no {name} key found (tried {})", tried.join("; "))))
}

fn stream_response(client: &mut TcpStream, response: ureq::Response) -> std::io::Result<()> {
    let status = response.status();
    let content_type = response.header("content-type").unwrap_or("application/json").to_string();
    write!(
        client,
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nConnection: close\r\nCache-Control: no-cache\r\n\r\n",
        reason(status)
    )?;
    client.flush()?;
    let mut reader = response.into_reader();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        client.write_all(&buffer[..read])?;
        client.flush()?;
    }
    Ok(())
}

fn respond(client: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        client,
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    )?;
    client.write_all(body)?;
    client.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find(&buffer, b"\r\n\r\n") {
            break position + 4;
        }
        if buffer.len() > MAX_HEAD {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let mut headers = Vec::new();
    let mut length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else { continue };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        if name == "content-length" {
            length = value.parse().ok();
        } else if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
        headers.push((name, value));
    }
    if length.is_some_and(|length| length > MAX_BODY) {
        return None;
    }
    let mut body = buffer[head_end..].to_vec();
    if chunked {
        while find(&body, b"\r\n0\r\n\r\n").is_none() && !body.ends_with(b"0\r\n\r\n") {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
            if body.len() > MAX_BODY {
                return None;
            }
        }
        body = decode_chunked(&body)?;
    } else if let Some(length) = length {
        while body.len() < length {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(length);
    }
    Some(Request { method, path, headers, body })
}

fn decode_chunked(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = find(data, b"\r\n")?;
        let size_text = std::str::from_utf8(&data[..line_end]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        data = &data[line_end + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Some(out)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Map a built-in Gemini model in a Gemini API path (`/v1beta/models/<id>:...`)
/// to Antigravity's configured model for `provider`. Bridged model ids in the
/// catalog (e.g. `deepseek-v4.1-flash`, picked with `--model` or the picker)
/// pass through unchanged. Anything else (non-Gemini) also passes through.
fn rewrite_model_path(provider: &str, path: &str) -> String {
    let Ok(catalog) = crate::catalog::Catalog::load(None) else { return path.to_string() };
    let Ok(providers) = catalog.tool_providers("antigravity") else { return path.to_string() };
    let Some(default) = providers.get(provider).and_then(|spec| spec.get("model")).and_then(Value::as_str)
    else {
        return path.to_string();
    };
    let bridge_models: Vec<String> = crate::tools::antigravity_bridge_choices(&catalog, provider)
        .into_iter()
        .map(|option| option.id)
        .collect();
    rewrite_model_in_path(path, default, &bridge_models)
}

fn rewrite_model_in_path(path: &str, default_model: &str, go_models: &[String]) -> String {
    let Some(index) = path.find("/models/") else { return path.to_string() };
    let start = index + "/models/".len();
    let rest = &path[start..];
    let end = rest.find([':', '?', '/']).unwrap_or(rest.len());
    let model = &rest[..end];
    if go_models.iter().any(|known| known == model) {
        return path.to_string();
    }
    let target =
        match crate::antigravity_acp::carrier_index(model).and_then(|index| go_models.get(index).cloned()) {
            Some(slug) => Some(slug),
            None if model.starts_with("gemini-") => Some(default_model.to_string()),
            None => None,
        };
    let Some(target) = target.filter(|target| !target.is_empty()) else { return path.to_string() };
    format!("{}{}{}", &path[..start], target, &rest[end..])
}

/// OpenCode's Gemini translator rejects function responses carried on a
/// `model` turn ("this part requires a native Gemini target"); they belong on
/// a `user` turn. Everything else in the body is forwarded as-is.
fn rewrite_body(body: &[u8]) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<Value>(body) else { return body.to_vec() };
    let Some(contents) = value.get_mut("contents").and_then(Value::as_array_mut) else {
        return body.to_vec();
    };
    let mut changed = false;
    for content in contents {
        let Some(object) = content.as_object_mut() else { continue };
        if object.get("role").and_then(Value::as_str) == Some("user") {
            continue;
        }
        let has_response = object
            .get("parts")
            .and_then(Value::as_array)
            .is_some_and(|parts| parts.iter().any(|part| part.get("functionResponse").is_some()));
        if has_response {
            object.insert("role".into(), Value::String("user".into()));
            changed = true;
        }
    }
    if changed {
        serde_json::to_vec(&value).unwrap_or_else(|_| body.to_vec())
    } else {
        body.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// A one-shot upstream: records the raw request, answers with `status`
    /// and `body`.
    fn upstream(status: u16, body: &'static str) -> (u16, mpsc::Receiver<String>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut data = Vec::new();
                let mut buffer = [0u8; 4096];
                let mut expected: Option<usize> = None;
                loop {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    data.extend_from_slice(&buffer[..read]);
                    if expected.is_none() {
                        if let Some(position) = find(&data, b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&data[..position]).into_owned();
                            let length = head
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            expected = Some(position + 4 + length);
                        }
                    }
                    if expected.is_some_and(|total| data.len() >= total) {
                        break;
                    }
                }
                let _ = sender.send(String::from_utf8_lossy(&data).into_owned());
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (port, receiver)
    }

    fn post(port: u16, body: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let request = format!(
            "POST /v1beta/models/deepseek-v4.1-flash:streamGenerateContent?alt=sse HTTP/1.1\r\nHost: 127.0.0.1\r\nx-goog-api-key: test-key-123\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn maps_builtin_gemini_models_to_the_go_default() {
        let go = vec!["deepseek-v4.1-flash".to_string(), "kimi-k3".to_string()];
        assert_eq!(
            rewrite_model_in_path(
                "/v1beta/models/gemini-3.1-pro-preview:streamGenerateContent?alt=sse",
                "deepseek-v4.1-flash",
                &go
            ),
            "/v1beta/models/deepseek-v4.1-flash:streamGenerateContent?alt=sse"
        );
        // A Go model already in the catalog is left alone.
        assert_eq!(
            rewrite_model_in_path(
                "/v1beta/models/kimi-k3:streamGenerateContent?alt=sse",
                "deepseek-v4.1-flash",
                &go
            ),
            "/v1beta/models/kimi-k3:streamGenerateContent?alt=sse"
        );
        // Non-Gemini custom ids and paths without a model pass through.
        assert_eq!(
            rewrite_model_in_path("/v1beta/models/my-model:generateContent", "deepseek-v4.1-flash", &go),
            "/v1beta/models/my-model:generateContent"
        );
        assert_eq!(rewrite_model_in_path("/health", "deepseek-v4.1-flash", &go), "/health");
        // With a full Go list, carriers map back to the Go model at their index.
        let full: Vec<String> = (0..8).map(|index| format!("go-{index}")).collect();
        assert_eq!(
            rewrite_model_in_path("/v1beta/models/gemini-4-neon:streamGenerateContent", "go-0", &full),
            "/v1beta/models/go-0:streamGenerateContent"
        );
        assert_eq!(
            rewrite_model_in_path(
                "/v1beta/models/gemini-3.1-pro-preview:streamGenerateContent?alt=sse",
                "go-0",
                &full
            ),
            "/v1beta/models/go-7:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn injects_the_session_header_and_rewrites_function_responses() {
        let (upstream_port, seen) = upstream(200, "data: {\"ok\":true}\n\n");
        let port = start(&format!("http://127.0.0.1:{upstream_port}"), "ses_test_1").unwrap();
        let body = r#"{"contents":[
            {"role":"user","parts":[{"text":"hi"}]},
            {"role":"model","parts":[{"functionCall":{"name":"x","args":{}}}]},
            {"role":"model","parts":[{"functionResponse":{"name":"x","response":{}}}]}
        ]}"#;
        let response = post(port, body);
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.ends_with("data: {\"ok\":true}\n\n"), "{response}");
        let request = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("x-opencode-session: ses_test_1"), "{request}");
        assert!(lower.contains("x-goog-api-key: test-key-123"), "{request}");
        assert!(lower.contains("/v1beta/models/deepseek-v4.1-flash:streamgeneratecontent?alt=sse"));
        let body = request.split("\r\n\r\n").nth(1).unwrap();
        let value: Value = serde_json::from_str(body).unwrap();
        let roles: Vec<&str> =
            value["contents"].as_array().unwrap().iter().map(|c| c["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "model", "user"]);
    }

    #[test]
    fn lists_go_models_for_gemini_model_discovery() {
        let port = start("http://127.0.0.1:1", "ses_test_list").unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(b"GET /v1beta/models?pageSize=100 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        let body = response.split("\r\n\r\n").nth(1).unwrap();
        let value: Value = serde_json::from_str(body).unwrap();
        let models = value["models"].as_array().unwrap();
        assert!(!models.is_empty());
        assert!(models.iter().any(|model| model["name"] == "models/deepseek-v4.1-flash"));
        assert!(models.iter().all(|model| model["supportedGenerationMethods"]
            .as_array()
            .unwrap()
            .iter()
            .any(|method| method == "streamGenerateContent")));
    }

    #[test]
    fn relays_provider_errors() {
        let (upstream_port, _seen) = upstream(400, r#"{"type":"error","error":{"message":"bad"}}"#);
        let port = start(&format!("http://127.0.0.1:{upstream_port}"), "ses_test_2").unwrap();
        let response = post(port, "{}");
        assert!(response.starts_with("HTTP/1.1 400 Bad Request"), "{response}");
        assert!(response.contains("\"message\":\"bad\""), "{response}");
    }
}
