//! Shared harness for the black-box behaviour tests.
//!
//! Every test drives the real `plugpanel` binary Cargo just built, in an
//! isolated home with fake harness binaries on PATH and a clean environment:
//! nothing reads the real machine's configs or Keychain. Tests only look at
//! what a user could see: output, exit status, the files plugpanel writes and
//! the routing page's HTTP API.

#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

pub const BIN: &str = env!("CARGO_BIN_EXE_plugpanel");

/// A tiny HTTP server that answers every request with `body`; returns its
/// port. For the model-list tests, which must not touch the network.
pub fn serve_models(body: impl Into<String>) -> u16 {
    let body = body.into();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            answer_once(&mut stream, &body);
        }
    });
    port
}

/// Like [`serve_models`], but answers one request and then goes away, so the
/// cache can be tested.
pub fn serve_models_once(body: impl Into<String>) -> u16 {
    let body = body.into();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            answer_once(&mut stream, &body);
        }
    });
    port
}

fn answer_once(stream: &mut std::net::TcpStream, body: &str) {
    let mut buf = [0u8; 4096];
    let _ = stream.read(&mut buf);
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes());
}
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Fake Hermes: `config set <key> <value>` / `config get <key>`, one file per
/// key under $HERMES_HOME/fake/.
pub const HERMES_FAKE: &str = r#"#!/bin/sh
store="$HERMES_HOME/fake"
if [ "$1 $2" = "config set" ]; then
  mkdir -p "$store" && printf '%s' "$4" > "$store/$3"
elif [ "$1 $2" = "config get" ]; then
  [ -f "$store/$3" ] && cat "$store/$3"
  echo
fi
"#;

pub fn exe(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A path as plugpanel displays it: under the account's real home as ~/...
/// (in a sandboxed build the account home can contain the temporary
/// directory, so expectations follow the same rule).
pub fn shown(path: impl AsRef<Path>) -> String {
    plugpanel::ui::display(&path.as_ref().to_string_lossy())
}

pub struct Status {
    /// `None`: unrecognised; `Some("-")`: not installed.
    pub provider: Option<String>,
    pub detail: String,
}

pub struct Launch {
    pub argv: Vec<String>,
    pub env: HashMap<String, String>,
    pub unset: Vec<String>,
}

/// An isolated machine: a home directory, fake harnesses and an environment.
pub struct Home {
    pub root: PathBuf,
    pub env: HashMap<String, String>,
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

impl Home {
    pub fn new() -> Home {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!("plugpanel-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let root = fs::canonicalize(&base).unwrap();
        let mut home = Home { root, env: HashMap::new() };
        for name in ["claude", "codex", "opencode", "kilo", "pi", "copilot", "antigravity"] {
            home.fake(name, "#!/bin/sh\nexit 0\n");
        }
        home.fake("hermes", HERMES_FAKE);
        let mut env = HashMap::new();
        for (key, rel) in [
            ("HOME", ""),
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_STATE_HOME", ".local/state"),
            ("XDG_CACHE_HOME", ".cache"),
            ("CLAUDE_CONFIG_DIR", ".claude"),
            ("CODEX_HOME", ".codex"),
            ("PI_CODING_AGENT_DIR", ".pi/agent"),
            ("HERMES_HOME", ".hermes"),
            ("COPILOT_HOME", ".copilot"),
        ] {
            let dir = home.root.join(rel);
            fs::create_dir_all(&dir).unwrap();
            env.insert(key.to_string(), dir.to_string_lossy().trim_end_matches('/').to_string());
        }
        for key in ["TMPDIR", "LANG", "LC_ALL"] {
            if let Ok(value) = std::env::var(key) {
                env.insert(key.to_string(), value);
            }
        }
        // Basic tools (sh, cat, sleep) for the fake harnesses; a sandboxed
        // build without /usr/bin passes its own in PLUGPANEL_TEST_PATH.
        let extra = std::env::var("PLUGPANEL_TEST_PATH").unwrap_or_default();
        let path: Vec<String> =
            [home.bin().to_string_lossy().into_owned(), extra, "/usr/bin".into(), "/bin".into()]
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect();
        env.insert("PATH".into(), path.join(":"));
        env.insert("PLUGPANEL_CATALOG".into(), home.catalog().to_string_lossy().into_owned());
        env.insert("PLUGPANEL_KEYSTORE".into(), "file".into()); // never the real Keychain
        home.env = env;
        home.write("catalog.toml", "[settings]\nself = \"plugpanel\"\n");
        home
    }

    pub fn bin(&self) -> PathBuf {
        self.root.join("bin")
    }

    pub fn catalog(&self) -> PathBuf {
        self.root.join("catalog.toml")
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    pub fn write_json(&self, rel: &str, value: Value) -> PathBuf {
        self.write(rel, &value.to_string())
    }

    pub fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
    }

    pub fn read_json(&self, rel: &str) -> Value {
        serde_json::from_str(&self.read(rel)).unwrap()
    }

    pub fn exists(&self, rel: &str) -> bool {
        self.path(rel).exists()
    }

    pub fn fake(&self, name: &str, script: &str) {
        exe(&self.bin().join(name), script);
    }

    /// The opencode-go key stored the way `opencode auth login` stores it.
    pub fn go_key(&self) -> &'static str {
        self.write_json(
            ".local/share/opencode/auth.json",
            serde_json::json!({"opencode-go": {"type": "api", "key": "go-secret"}}),
        );
        "go-secret"
    }

    // -- running plugpanel ---------------------------------------------------

    pub fn command(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(BIN);
        command.args(args).env_clear().envs(&self.env);
        for (k, v) in extra_env {
            command.env(k, v);
        }
        command
    }

    pub fn run_with(&self, args: &[&str], env: &[(&str, &str)], input: Option<&str>) -> Output {
        let mut command = self.command(args, env);
        command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn plugpanel");
        if let Some(text) = input {
            child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
        }
        child.wait_with_output().unwrap()
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, &[], None)
    }

    /// Run plugpanel, require success, return stdout.
    pub fn ok_with(&self, args: &[&str], env: &[(&str, &str)], input: Option<&str>) -> String {
        let out = self.run_with(args, env, input);
        assert!(
            out.status.success(),
            "{args:?} failed\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn ok(&self, args: &[&str]) -> String {
        self.ok_with(args, &[], None)
    }

    /// Run plugpanel, require exit status 1, return stderr.
    pub fn fails_with(&self, args: &[&str], env: &[(&str, &str)], input: Option<&str>) -> String {
        let out = self.run_with(args, env, input);
        assert_eq!(
            out.status.code(),
            Some(1),
            "{args:?}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stderr).unwrap()
    }

    pub fn fails(&self, args: &[&str]) -> String {
        self.fails_with(args, &[], None)
    }

    pub fn status(&self, tool: &str) -> Status {
        let out = self.ok(&["status", tool]);
        // "<name>  <provider padded to 12> <detail>"
        let line = out.trim().lines().last().unwrap().trim().to_string();
        let (_name, rest) = line.split_once(char::is_whitespace).unwrap();
        let rest = rest.trim_start();
        let (provider, detail) = match rest.split_once(char::is_whitespace) {
            Some((p, d)) => (p.to_string(), d.trim_start().to_string()),
            None => (rest.to_string(), String::new()),
        };
        Status { provider: (provider != "unrecognised").then_some(provider), detail }
    }

    /// `plugpanel run --print`: argv, the env it sets/changes, and what it unsets.
    pub fn launch_with(&self, args: &[&str], env: &[(&str, &str)]) -> Launch {
        let mut full = vec!["run", "--print"];
        full.extend_from_slice(args);
        let value: Value = serde_json::from_str(&self.ok_with(&full, env, None)).unwrap();
        Launch {
            argv: value["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect(),
            env: value["env"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
                .collect(),
            unset: value["unset"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect(),
        }
    }

    pub fn launch(&self, args: &[&str]) -> Launch {
        self.launch_with(args, &[])
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub fn args_after_bin(launch: &Launch) -> Vec<&str> {
    launch.argv[1..].iter().map(String::as_str).collect()
}

pub fn contains(haystack: &str, needle: &str) {
    assert!(haystack.contains(needle), "expected {needle:?} in:\n{haystack}");
}

// ---------------------------------------------------------------------------
// The routing page's server
// ---------------------------------------------------------------------------

pub struct Server {
    child: Child,
    pub port: u16,
    pub token: String,
}

pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

pub struct Req<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub body: Option<String>,
    pub token: bool,
    pub host: Option<String>,
    pub content_type: Option<&'a str>,
}

impl<'a> Req<'a> {
    pub fn get(path: &'a str) -> Req<'a> {
        Req { method: "GET", path, body: None, token: true, host: None, content_type: None }
    }

    pub fn post(path: &'a str, body: Value) -> Req<'a> {
        Req {
            method: "POST",
            path,
            body: Some(body.to_string()),
            token: true,
            host: None,
            content_type: None,
        }
    }

    pub fn raw(path: &'a str, body: &str) -> Req<'a> {
        Req {
            method: "POST",
            path,
            body: Some(body.to_string()),
            token: true,
            host: None,
            content_type: None,
        }
    }

    pub fn no_token(mut self) -> Self {
        self.token = false;
        self
    }

    pub fn host(mut self, host: &str) -> Self {
        self.host = Some(host.to_string());
        self
    }

    pub fn content_type(mut self, value: &'a str) -> Self {
        self.content_type = Some(value);
        self
    }
}

impl Server {
    pub fn start(home: &Home) -> Server {
        let mut child = home
            .command(&["ui", "--port", "0", "--no-open"], &[])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start plugpanel ui");
        let mut stdout = child.stdout.take().unwrap();
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while stdout.read(&mut byte).unwrap_or(0) == 1 && byte[0] != b'\n' {
            line.push(byte[0]);
        }
        let line = String::from_utf8(line).unwrap();
        let rest = line
            .strip_prefix("plugpanel ui: http://127.0.0.1:")
            .unwrap_or_else(|| panic!("unexpected: {line}"));
        let (port, token) = rest.split_once("/?token=").unwrap();
        // Keep draining stdout so the server never blocks on a full pipe.
        std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = stdout.read_to_end(&mut sink);
        });
        Server { child, port: port.parse().unwrap(), token: token.trim().to_string() }
    }

    pub fn request(&self, req: Req) -> HttpResponse {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let host = req.host.clone().unwrap_or_else(|| format!("127.0.0.1:{}", self.port));
        let mut head =
            format!("{} {} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n", req.method, req.path);
        if req.token {
            head += &format!("X-Plugpanel-Token: {}\r\n", self.token);
        }
        let body = req.body.unwrap_or_default();
        if !body.is_empty() {
            head += &format!(
                "Content-Type: {}\r\nContent-Length: {}\r\n",
                req.content_type.unwrap_or("application/json"),
                body.len()
            );
        }
        head += "\r\n";
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(body.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("response head");
        let head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let mut lines = head.lines();
        let status: u16 = lines.next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        HttpResponse { status, headers, body: raw[split + 4..].to_vec() }
    }

    pub fn state(&self) -> Value {
        let response = self.request(Req::get("/api/state"));
        assert_eq!(response.status, 200, "{}", response.text());
        response.json()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn tool<'a>(state: &'a Value, id: &str) -> &'a Value {
    state["tools"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap()
}

pub fn provider<'a>(state: &'a Value, id: &str) -> &'a Value {
    state["providers"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap()
}

/// Poll `check` until it returns Some, or panic after `seconds`.
pub fn eventually<T>(seconds: u64, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "condition not met within {seconds}s");
        std::thread::sleep(Duration::from_millis(200));
    }
}
