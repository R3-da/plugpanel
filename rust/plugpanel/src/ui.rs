//! `plugpanel ui`: a local web page for linking harnesses to providers.
//!
//! The server listens on 127.0.0.1 only, and every API call must carry the
//! random token from the URL that `plugpanel ui` prints and opens. Requests
//! whose Host header is not the loopback address are refused, which blocks
//! DNS rebinding from a web page. Keys never leave the server: the page only
//! learns whether a credential resolves and from which kind of source.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::catalog::{self, Catalog};
use crate::cli::model_of;
use crate::shims::default_switch;
use crate::tools::{self, which_harness, Status, Tool};
use crate::util::{
    path_str, process_env, random_bytes, realpath, same_secret, shell_join, token_urlsafe, user_home,
    which_any,
};
use crate::{credentials, keystore, Error, Result, UI_HTML, VERSION};

const MAX_BODY: usize = 64 * 1024;
const LOGIN_TTL: Duration = Duration::from_secs(15);

/// Show paths under the real home directory as ~/... (sandbox paths stay full).
pub fn display(text: &str) -> String {
    let home = user_home();
    if home.is_empty() || home == "/" {
        return text.to_string();
    }
    let shown = text.replace(&format!("{home}/"), "~/");
    if cfg!(windows) {
        shown.replace(&format!("{home}\\"), "~\\")
    } else {
        shown
    }
}

fn one_shot(catalog: &Catalog, tool: &str, provider: &str) -> String {
    let spec = catalog.tool(tool).cloned().unwrap_or_default();
    let prefix_source = ["command", "binary"]
        .iter()
        .find_map(|k| spec.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()))
        .unwrap_or(tool)
        .to_string();
    let prefix = Path::new(&prefix_source)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(prefix_source);
    let names: Vec<String> = catalog
        .provider(provider)
        .get("shim_names")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| vec![provider.to_string()]);
    let shortest = names.iter().fold(&names[0], |best, n| if n.len() < best.len() { n } else { best });
    format!("{prefix}-{shortest}")
}

// ---------------------------------------------------------------------------
// Caches shared by every request
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Caches {
    /// Login status commands start a whole harness (about a second each), so
    /// they run in the background and the page gets the last answer at once.
    logins: HashMap<String, (Instant, Option<bool>)>,
    checking: HashSet<String>,
    /// A harness's status comes from its own files, so it is cached until
    /// one of them changes.
    statuses: HashMap<String, (String, Status)>,
}

fn caches() -> &'static Mutex<Caches> {
    static CACHES: OnceLock<Mutex<Caches>> = OnceLock::new();
    CACHES.get_or_init(|| Mutex::new(Caches::default()))
}

/// (last known login state, whether a check is still pending).
fn login_state(catalog: &Catalog, tool: &Tool, running: bool) -> (Option<bool>, bool) {
    let mut cache = caches().lock().unwrap();
    let cached = cache.logins.get(tool.name).copied();
    let max_age = if running { Duration::from_secs(2) } else { LOGIN_TTL };
    let stale = cached.is_none_or(|(at, _)| at.elapsed() >= max_age);
    if stale && !cache.checking.contains(tool.name) {
        cache.checking.insert(tool.name.to_string());
        let catalog = catalog.clone();
        let name = tool.name;
        thread::spawn(move || {
            let value = tools::get(&catalog, name).ok().and_then(|t| t.logged_in());
            let mut caches = caches().lock().unwrap();
            caches.checking.remove(name);
            caches.logins.insert(name.to_string(), (Instant::now(), value));
        });
    }
    (cached.and_then(|(_, v)| v), cached.is_none())
}

fn fingerprint(tool: &Tool) -> String {
    let mut marks = Vec::new();
    for (_, path) in tool.files() {
        let mark = fs::metadata(&path)
            .ok()
            .map(|m| {
                let nanos = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                format!("{nanos}:{}", m.len())
            })
            .unwrap_or_else(|| "-".into());
        marks.push(format!("{}={mark}", path.display()));
    }
    format!("{}|{}", marks.join(";"), Value::Object(tool.spec.clone()))
}

fn cached_status(tool: &Tool) -> Result<Status> {
    let key = fingerprint(tool);
    if let Some((mark, status)) = caches().lock().unwrap().statuses.get(tool.name) {
        if *mark == key {
            return Ok(status.clone());
        }
    }
    let status = tool.status()?;
    caches().lock().unwrap().statuses.insert(tool.name.to_string(), (key, status.clone()));
    Ok(status)
}

// ---------------------------------------------------------------------------
// Logins started from the page
// ---------------------------------------------------------------------------

/// A harness login running in the background, with its captured output.
pub struct Login {
    child: Child,
    log: PathBuf,
    code: Option<i32>,
}

impl Login {
    fn start(argv: &[String]) -> Result<Login> {
        let suffix: String = random_bytes(8).iter().map(|b| format!("{b:02x}")).collect();
        let log = std::env::temp_dir().join(format!("plugpanel-login-{suffix}.log"));
        let file = fs::File::create(&log).map_err(|e| Error(format!("cannot capture the login: {e}")))?;
        let err = file.try_clone().map_err(|e| Error(e.to_string()))?;
        let mut command = Command::new(&argv[0]);
        command.args(&argv[1..]).stdin(Stdio::null()).stdout(file).stderr(err);
        let child = crate::sys::detach(&mut command)
            .spawn()
            .map_err(|e| Error(format!("cannot start {}: {e}", argv[0])))?;
        Ok(Login { child, log, code: None })
    }

    fn poll(&mut self) -> Option<i32> {
        if self.code.is_none() {
            if let Ok(Some(status)) = self.child.try_wait() {
                self.code = Some(status.code().unwrap_or(-1));
            }
        }
        self.code
    }

    fn output(&self) -> String {
        let mut buf = Vec::new();
        if let Ok(file) = fs::File::open(&self.log) {
            let _ = file.take(64 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn failure(&mut self) -> String {
        let output = self.output();
        let lines: Vec<&str> = output.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(2)..].join(" ");
        let tail: String = tail.chars().take(300).collect();
        if tail.is_empty() {
            format!(
                "exited with code {}",
                self.poll().map(|c| c.to_string()).unwrap_or_else(|| "None".into())
            )
        } else {
            tail
        }
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.log);
    }
}

#[derive(Default)]
pub struct LoginTable {
    pub running: HashMap<String, Login>,
    pub errors: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// The page's state
// ---------------------------------------------------------------------------

/// The /nix/store/<hash>-<name> directory a path lives in, if any.
fn store_package(path: &Path) -> Option<String> {
    let resolved = realpath(path);
    let parts: Vec<String> =
        resolved.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    (parts.len() > 3 && parts[1] == "nix" && parts[2] == "store").then(|| format!("/nix/store/{}", parts[3]))
}

/// The newer installed plugpanel, when this page runs an older build.
///
/// `plugpanel ui` keeps running across a package update, and an old page would
/// keep switching with old code. Only Nix store builds are compared.
pub fn outdated_by() -> Option<String> {
    let running = store_package(&std::env::current_exe().ok()?)?;
    let installed = store_package(Path::new(&which_any("plugpanel")?))?;
    (installed != running).then_some(installed)
}

/// Everything the page draws. Contains no secrets.
pub fn build_state(catalog: &Catalog, logins: &mut LoginTable) -> Result<Value> {
    // A login that just finished: forget it, keep why it failed, re-check status.
    let finished: Vec<String> =
        logins.running.iter_mut().filter_map(|(n, l)| l.poll().map(|_| n.clone())).collect();
    for name in finished {
        if let Some(mut login) = logins.running.remove(&name) {
            if login.poll() != Some(0) {
                let why = login.failure();
                logins.errors.insert(name.clone(), why);
            }
        }
        caches().lock().unwrap().logins.remove(&name);
    }
    let env = process_env();
    let store = keystore::describe();
    let mut providers = Vec::new();
    for (name, spec) in catalog.providers() {
        let credential = spec.get("credential").and_then(Value::as_str);
        let (mut has_key, mut key_source, mut key_tried) = (Value::Null, None, Vec::new());
        if let Some(credential) = credential {
            let (key, tried) = credentials::resolve(catalog, credential, &env)?;
            has_key = Value::Bool(key.is_some());
            if key.is_some() {
                key_source = tried.last().cloned();
            }
            key_tried = tried.iter().map(|t| display(t)).collect();
        }
        providers.push(json!({
            "id": name,
            "label": spec.get("label").and_then(Value::as_str).unwrap_or(name),
            "description": spec.get("description").and_then(Value::as_str).unwrap_or(""),
            "credential": credential,
            "has_key": has_key,
            "key_source": key_source.as_deref().map(display),
            "key_tried": key_tried,
            "key_saved": key_source.as_deref() == Some(store.as_str()),
            "builtin": catalog.builtin_providers.contains(name),
        }));
    }

    let mut harnesses = Vec::new();
    for name in tools::configured(catalog) {
        let tool = tools::get(catalog, name)?;
        let binary = which_harness(&tool);
        let tool_providers = catalog.tool_providers(name)?;
        let files: Vec<Value> = tool
            .files()
            .into_iter()
            .map(|(label, path)| json!({"label": label, "path": display(&path_str(&path)), "exists": path.exists()}))
            .collect();
        let models: Map<String, Value> =
            tool_providers.iter().map(|(p, s)| (p.clone(), json!(model_of(s)))).collect();
        let efforts: Map<String, Value> = tool_providers
            .iter()
            .map(|(p, s)| (p.clone(), json!(s.as_object().and_then(catalog::effort_of))))
            .collect();
        let model_options: Map<String, Value> = tool_providers
            .keys()
            .map(|provider| {
                let options: Vec<Value> = tools::model_options(catalog, name, provider)
                    .into_iter()
                    .map(|o| json!({"id": o.id, "label": o.label}))
                    .collect();
                (provider.clone(), json!(options))
            })
            .collect();
        let one_shots: Map<String, Value> =
            tool_providers.keys().map(|p| (p.clone(), json!(one_shot(catalog, name, p)))).collect();
        let switch = tool
            .spec
            .get("switch_command")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| default_switch(name).map(String::from));
        let mut entry = json!({
            "id": name,
            "label": tool.label(),
            "installed": binary.is_some(),
            "binary": binary.as_deref().map(display),
            "config": display(&path_str(&tool.config_path())),
            "files": files,
            "subscription": tool.spec.get("subscription"),
            "supported": tool_providers.keys().collect::<Vec<_>>(),
            "models": models,
            "efforts": efforts,
            "model_options": model_options,
            "one_shots": one_shots,
            "switch_command": switch,
            "provider": Value::Null,
            "detail": "",
            "error": Value::Null,
            "login": Value::Null,
        });
        let argv = if binary.is_some() { tool.login_argv() } else { None };
        if let Some(argv) = argv {
            let running = logins.running.get_mut(name).is_some_and(|l| l.poll().is_none());
            let (logged_in, checking) = login_state(catalog, &tool, running);
            let program =
                Path::new(&argv[0]).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let command = shell_join(&[vec![program], argv[1..].to_vec()].concat());
            let error =
                if running || logged_in == Some(true) { None } else { logins.errors.get(name).cloned() };
            entry["login"] = json!({
                "command": command,
                "logged_in": logged_in,
                "checking": checking,
                "running": running,
                "error": error,
            });
        }
        if binary.is_some() {
            match cached_status(&tool) {
                Ok(status) => {
                    entry["provider"] = json!(status.provider);
                    entry["detail"] = json!(display(&status.detail));
                }
                Err(error) => entry["error"] = json!(error.0),
            }
        }
        harnesses.push(entry);
    }
    let home = crate::util::home_dir();
    let sandbox = (path_str(&home) != user_home()).then(|| path_str(&home));
    Ok(json!({
        "version": VERSION,
        "catalog": catalog.sources.iter().map(|s| display(s)).collect::<Vec<_>>(),
        "catalog_missing": catalog.missing.iter().map(|s| display(s)).collect::<Vec<_>>(),
        "home": user_home(),
        "keystore": store,
        "sandbox": sandbox,
        "outdated_by": outdated_by(),
        "effort_levels": catalog::EFFORT_LEVELS,
        "disabled_providers": catalog.disabled_providers,
        "disabled_tools": catalog.disabled_tools,
        "providers": providers,
        "tools": harnesses,
    }))
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------

pub struct Server {
    pub token: String,
    pub port: u16,
    catalog_path: Option<PathBuf>,
    /// Serialises changes, and holds the logins started from the page.
    logins: Mutex<LoginTable>,
}

impl Server {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/?token={}", self.port, self.token)
    }

    fn allowed_host(&self, host: &str) -> bool {
        host == format!("127.0.0.1:{}", self.port) || host == format!("localhost:{}", self.port)
    }

    fn catalog(&self) -> Result<Catalog> {
        // Reload on every request so catalog edits show up without a restart.
        Catalog::load(self.catalog_path.as_deref())
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct Response {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

fn json_response(status: u16, value: Value) -> Response {
    Response { status, content_type: "application/json", body: value.to_string().into_bytes() }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        500 => "Internal Server Error",
        _ => "",
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => match u8::from_str_radix(&text[i + 1..i + 3], 16) {
                Ok(byte) => {
                    out.push(byte);
                    i += 2;
                }
                Err(_) => out.push(b'%'),
            },
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(query: &str, name: &str) -> String {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
        .find(|(k, _)| percent_decode(k) == name)
        .map(|(_, v)| percent_decode(v))
        .unwrap_or_default()
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = HashMap::new();
    let mut total = 0;
    loop {
        let mut header = String::new();
        let n = reader.read_line(&mut header).ok()?;
        total += n;
        if n == 0 || total > MAX_BODY || header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = Vec::new();
    if length > 0 && length <= MAX_BODY {
        body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.clone(), String::new()),
    };
    Some(Request { method, path, query, headers, body })
}

fn write_response(stream: &mut TcpStream, response: Response) {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        response.status,
        reason(response.status),
        response.content_type,
        response.body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

impl Server {
    fn guard(&self, request: &Request, token_in_query: bool) -> Option<Response> {
        let host = request.headers.get("host").map(String::as_str).unwrap_or("");
        if !self.allowed_host(host) {
            return Some(json_response(403, json!({"error": "unexpected Host header"})));
        }
        let token = if token_in_query {
            query_param(&request.query, "token")
        } else {
            request.headers.get("x-plugpanel-token").cloned().unwrap_or_default()
        };
        if !same_secret(&token, &self.token) {
            return Some(json_response(403, json!({"error": "missing or wrong token"})));
        }
        None
    }

    fn handle(&self, request: Request) -> Response {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/") => {
                if let Some(denied) = self.guard(&request, true) {
                    return denied;
                }
                let body = UI_HTML.replace("__PLUGPANEL_TOKEN__", &self.token);
                Response { status: 200, content_type: "text/html; charset=utf-8", body: body.into_bytes() }
            }
            ("GET", "/api/state") => {
                if let Some(denied) = self.guard(&request, false) {
                    return denied;
                }
                let state = self.catalog().and_then(|c| build_state(&c, &mut self.logins.lock().unwrap()));
                match state {
                    Ok(state) => json_response(200, state),
                    Err(error) => json_response(500, json!({"error": error.0})),
                }
            }
            ("GET", "/api/models") => {
                if let Some(denied) = self.guard(&request, false) {
                    return denied;
                }
                let result = self.catalog().and_then(|catalog| {
                    let tool = tools::get(&catalog, &query_param(&request.query, "tool"))?;
                    let provider = tool.resolve(&query_param(&request.query, "provider"))?;
                    let refresh = query_param(&request.query, "refresh") == "1";
                    let (options, source, error) =
                        crate::models::options_or_catalog(&catalog, tool.name, &provider, refresh);
                    Ok(json!({
                        "options": options
                            .iter()
                            .map(|o| json!({"id": o.id, "label": o.label}))
                            .collect::<Vec<_>>(),
                        "source": source,
                        "error": error,
                    }))
                });
                match result {
                    Ok(value) => json_response(200, value),
                    Err(error) => json_response(422, json!({"error": error.0})),
                }
            }
            ("POST", path)
                if [
                    "/api/use",
                    "/api/key",
                    "/api/key/remove",
                    "/api/login",
                    "/api/model",
                    "/api/effort",
                    "/api/provider/add",
                    "/api/provider/remove",
                    "/api/provider/restore",
                    "/api/tool/add",
                    "/api/tool/remove",
                ]
                .contains(&path) =>
            {
                if let Some(denied) = self.guard(&request, false) {
                    return denied;
                }
                let content_type = request
                    .headers
                    .get("content-type")
                    .map(|v| v.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
                    .unwrap_or_else(|| "text/plain".into());
                if content_type != "application/json" {
                    return json_response(415, json!({"error": "expected JSON"}));
                }
                if request.body.is_empty() || request.body.len() > MAX_BODY {
                    return json_response(400, json!({"error": "bad request body"}));
                }
                let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(&request.body) else {
                    return json_response(400, json!({"error": "expected a JSON object"}));
                };
                let mut logins = self.logins.lock().unwrap();
                let result = self.catalog().and_then(|catalog| {
                    let (message, catalog) = match path {
                        "/api/use" => (use_provider(&catalog, &body)?, catalog),
                        "/api/key" => (key_set(&catalog, &body)?, catalog),
                        "/api/key/remove" => (key_remove(&catalog, &body)?, catalog),
                        "/api/model" => {
                            let message = model_set(&catalog, &body)?;
                            // Reload for the new state, and re-apply when the
                            // pick is on the link the harness uses now.
                            let fresh = Catalog::load(self.catalog_path.as_deref())?;
                            let tool = tools::get(&fresh, &field(&body, "tool")?)?;
                            let provider = tool.resolve(&field(&body, "provider")?)?;
                            if tool.status().ok().and_then(|s| s.provider).as_deref()
                                == Some(provider.as_str())
                            {
                                tool.set(&provider)?;
                            }
                            (message, fresh)
                        }
                        "/api/effort" => {
                            let message = effort_set(&catalog, &body)?;
                            let fresh = Catalog::load(self.catalog_path.as_deref())?;
                            let tool = tools::get(&fresh, &field(&body, "tool")?)?;
                            let provider = tool.resolve(&field(&body, "provider")?)?;
                            if tool.status().ok().and_then(|s| s.provider).as_deref()
                                == Some(provider.as_str())
                            {
                                if body.get("effort").is_none_or(|v| {
                                    v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty())
                                }) {
                                    tool.clear_effort()?;
                                }
                                tool.set(&provider)?;
                            }
                            (message, fresh)
                        }
                        "/api/provider/add" => {
                            let message = provider_add(self.catalog_path.as_deref(), &body)?;
                            let fresh = Catalog::load(self.catalog_path.as_deref())?;
                            (message, fresh)
                        }
                        "/api/provider/remove" => {
                            let id = field(&body, "id")?;
                            catalog::remove_provider(self.catalog_path.as_deref(), id.trim())?;
                            let fresh = Catalog::load(self.catalog_path.as_deref())?;
                            (format!("removed provider '{}'", id.trim()), fresh)
                        }
                        "/api/provider/restore" => {
                            let id = field(&body, "id")?;
                            catalog::restore_provider(self.catalog_path.as_deref(), id.trim())?;
                            let fresh = Catalog::load(self.catalog_path.as_deref())?;
                            (format!("restored provider '{}'", id.trim()), fresh)
                        }
                        "/api/tool/add" => {
                            let id = field(&body, "id")?;
                            let label = body.get("label").and_then(Value::as_str);
                            let binary = body.get("binary").and_then(Value::as_str);
                            catalog::add_tool(self.catalog_path.as_deref(), id.trim(), label, binary)?;
                            let fresh = Catalog::load(self.catalog_path.as_deref())?;
                            (format!("enabled harness '{}'", id.trim()), fresh)
                        }
                        "/api/tool/remove" => {
                            let id = field(&body, "id")?;
                            catalog::remove_tool(self.catalog_path.as_deref(), id.trim())?;
                            let fresh = Catalog::load(self.catalog_path.as_deref())?;
                            (format!("removed harness '{}'", id.trim()), fresh)
                        }
                        _ => (start_login(&catalog, &body, &mut logins)?, catalog),
                    };
                    let state = build_state(&catalog, &mut logins)?;
                    Ok(json!({"message": message, "state": state}))
                });
                match result {
                    Ok(value) => json_response(200, value),
                    Err(error) if error.0 == MALFORMED => {
                        json_response(400, json!({"error": "missing or malformed fields"}))
                    }
                    Err(error) => json_response(422, json!({"error": error.0})),
                }
            }
            _ => json_response(404, json!({"error": "not found"})),
        }
    }
}

const MALFORMED: &str = "\u{0}malformed";

fn field(body: &Map<String, Value>, name: &str) -> Result<String> {
    match body.get(name) {
        None => Err(Error(MALFORMED.into())),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(other) => Ok(crate::files::value_text(other)),
    }
}

fn installed<'a>(catalog: &'a Catalog, name: &str) -> Result<Tool<'a>> {
    let tool = tools::get(catalog, name)?;
    if which_harness(&tool).is_none() {
        return Err(Error(format!("{} is not installed", tool.label())));
    }
    Ok(tool)
}

fn use_provider(catalog: &Catalog, body: &Map<String, Value>) -> Result<String> {
    let tool = installed(catalog, &field(body, "tool")?)?;
    let provider = tool.resolve(&field(body, "provider")?)?;
    tool.set(&provider)
}

fn credential(catalog: &Catalog, body: &Map<String, Value>) -> Result<String> {
    let name = field(body, "credential")?;
    if !catalog.credentials().contains_key(&name) {
        return Err(Error(format!("unknown credential '{name}'")));
    }
    Ok(name)
}

fn key_set(catalog: &Catalog, body: &Map<String, Value>) -> Result<String> {
    let name = credential(catalog, body)?;
    match body.get("key") {
        None => Err(Error(MALFORMED.into())),
        Some(Value::String(value)) => Ok(format!("saved in {}", keystore::put(&name, value)?)),
        Some(_) => Err(Error("the key must be text".into())),
    }
}

fn key_remove(catalog: &Catalog, body: &Map<String, Value>) -> Result<String> {
    let name = credential(catalog, body)?;
    Ok(if keystore::remove(&name)? { "removed".into() } else { "nothing saved in plugpanel".into() })
}

/// Pick (or with `model: null`, reset) the model of one harness-provider link.
fn model_set(catalog: &Catalog, body: &Map<String, Value>) -> Result<String> {
    let tool = installed(catalog, &field(body, "tool")?)?;
    let provider = tool.resolve(&field(body, "provider")?)?;
    let model = match body.get("model") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Null) | None => None,
        Some(_) => return Err(Error("the model must be text".into())),
    };
    catalog::set_model_override(tool.name, &provider, model.as_deref())?;
    Ok(match &model {
        Some(model) => format!("{}: {provider}: model {model}", tool.label()),
        None => format!("{}: {provider}: model back to the catalog default", tool.label()),
    })
}

/// Pick (or with `effort: null`, reset) the reasoning effort of one link.
fn effort_set(catalog: &Catalog, body: &Map<String, Value>) -> Result<String> {
    let tool = installed(catalog, &field(body, "tool")?)?;
    let provider = tool.resolve(&field(body, "provider")?)?;
    let effort = match body.get("effort") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Null) | None => None,
        Some(_) => return Err(Error("the effort must be text".into())),
    };
    catalog::set_effort_override(tool.name, &provider, effort.as_deref())?;
    Ok(match &effort {
        Some(effort) => format!("{}: {provider}: effort {effort}", tool.label()),
        None => format!("{}: {provider}: effort back to default", tool.label()),
    })
}

fn provider_add(catalog_path: Option<&Path>, body: &Map<String, Value>) -> Result<String> {
    let id = field(body, "id")?;
    let label = body.get("label").and_then(Value::as_str).unwrap_or("");
    let description = body.get("description").and_then(Value::as_str).unwrap_or("");
    let base_url = body.get("base_url").and_then(Value::as_str).unwrap_or("");
    let anthropic_base_url = body.get("anthropic_base_url").and_then(Value::as_str);
    let env_var = body.get("env_var").and_then(Value::as_str).unwrap_or("");
    let models_url = body.get("models_url").and_then(Value::as_str).unwrap_or("");
    let models_auth = body.get("models_auth").and_then(Value::as_str).unwrap_or("bearer");
    let default_model = body.get("default_model").and_then(Value::as_str).unwrap_or("");
    let tools: Vec<String> = body
        .get("tools")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default();
    let new = catalog::NewProvider {
        id: &id,
        label,
        description,
        base_url,
        anthropic_base_url,
        env_var,
        models_url,
        models_auth,
        default_model,
        tools: &tools,
    };
    catalog::add_provider(catalog_path, &new)?;
    Ok(format!("added provider '{}'", id.trim()))
}

/// Start the harness's own login in the background; it opens the browser.
fn start_login(catalog: &Catalog, body: &Map<String, Value>, logins: &mut LoginTable) -> Result<String> {
    let tool = installed(catalog, &field(body, "tool")?)?;
    let Some(argv) = tool.login_argv() else {
        return Err(Error(format!("{} has no login command", tool.label())));
    };
    if let Some(running) = logins.running.get_mut(tool.name) {
        if running.poll().is_none() {
            return Ok("login already in progress".into());
        }
    }
    let mut login = Login::start(&argv)?;
    logins.errors.remove(tool.name);
    caches().lock().unwrap().logins.remove(tool.name);
    let deadline = Instant::now() + Duration::from_secs(3);
    while login.poll().is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let code = login.poll();
    let output = login.output();
    let program =
        Path::new(&argv[0]).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let command = shell_join(&[vec![program], argv[1..].to_vec()].concat());
    if matches!(code, Some(c) if c != 0) {
        return Err(Error(format!("`{command}` failed here, try it in a terminal ({})", login.failure())));
    }
    let url = output
        .split(|c: char| c.is_whitespace())
        .find_map(|word| word.find("https://").map(|i| &word[i..]))
        .map(|u| u.split(['\'', '"', '<', '>']).next().unwrap_or("").to_string())
        .unwrap_or_default();
    logins.running.insert(tool.name.to_string(), login);
    Ok(url)
}

fn open_browser(url: &str) {
    crate::sys::open_url(url);
}

/// Bind the server; the caller decides how to run it.
pub fn bind(port: u16, catalog_path: Option<PathBuf>) -> Result<(Arc<Server>, TcpListener)> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| Error(format!("cannot listen on 127.0.0.1:{port}: {e}")))?;
    let port = listener.local_addr().map_err(|e| Error(e.to_string()))?.port();
    let server = Arc::new(Server {
        token: token_urlsafe(24),
        port,
        catalog_path,
        logins: Mutex::new(LoginTable::default()),
    });
    Ok((server, listener))
}

/// Accept connections until the listener fails.
pub fn run_server(server: Arc<Server>, listener: TcpListener) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let server = Arc::clone(&server);
        thread::spawn(move || {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
            if let Some(request) = read_request(&mut stream) {
                let response = server.handle(request);
                write_response(&mut stream, response);
            }
        });
    }
}

pub fn serve(port: u16, catalog_path: Option<PathBuf>, open: bool) -> Result<()> {
    let (server, listener) = bind(port, catalog_path)?;
    let url = server.url();
    println!("plugpanel ui: {url}");
    println!("Press Ctrl+C to stop.");
    let _ = std::io::stdout().flush();
    if open {
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            open_browser(&url);
        });
    }
    run_server(server, listener);
    Ok(())
}
