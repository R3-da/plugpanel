//! Catalog, credentials, keys, shims and the general CLI.

// The fake harnesses are shell scripts, so these run on macOS and Linux only.
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use common::*;
use serde_json::{json, Value};

// --- catalog ---------------------------------------------------------------

#[test]
fn user_catalog_merges_on_defaults() {
    let home = Home::new();
    home.write("catalog.toml", "[tools.codex.providers.go]\nmodel = \"glm-5.3\"\n");
    let data: Value = serde_json::from_str(&home.ok(&["catalog"])).unwrap();
    let go = &data["tools"]["codex"]["providers"]["go"];
    assert_eq!(go["model"], "glm-5.3");
    assert_eq!(go["model_provider"], "opencode_go"); // untouched default
                                                     // Arrays replace, they are not merged.
    home.write("catalog.toml", "[credentials.openrouter]\nsources = [{ env = \"MINE\" }]\n");
    let data: Value = serde_json::from_str(&home.ok(&["catalog"])).unwrap();
    assert_eq!(data["credentials"]["openrouter"]["sources"], json!([{"env": "MINE"}]));
}

#[test]
fn catalog_reports_its_sources() {
    let home = Home::new();
    let out = home.run(&["catalog"]);
    assert!(out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stderr.trim(), format!("# sources: built-in, {}", home.catalog().display()));
    assert_eq!(home.ok(&["catalog", "--path"]).trim(), home.catalog().to_string_lossy());
}

#[test]
fn catalog_flag_overrides_the_default_path() {
    let home = Home::new();
    let other = home.write("other.toml", "[tools.codex.providers.go]\nmodel = \"from-flag\"\n");
    let out = home.ok(&["--catalog", &other.to_string_lossy(), "catalog"]);
    let data: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(data["tools"]["codex"]["providers"]["go"]["model"], "from-flag");
}

// --- picking a model per link ---------------------------------------------

#[test]
fn models_ask_the_provider_and_cache_its_answer() {
    let home = Home::new();
    let port = serve_models_once(r#"{"data":[{"id":"live-a","name":"Live A"},{"id":"live-b"}]}"#);
    home.write(
        "catalog.toml",
        &format!("[providers.go]\nmodels_url = \"http://127.0.0.1:{port}/models\"\nmodels_auth = \"none\"\n"),
    );
    let out = home.ok(&["models", "codex", "go"]);
    contains(&out, "live-a");
    contains(&out, "live-b");
    contains(&out, "[live]");
    // The provider is gone now: an hour of cache still answers.
    let again = home.ok(&["models", "codex", "go"]);
    contains(&again, "live-a");
    contains(&again, "[cached]");
    let json: Value = serde_json::from_str(&home.ok(&["models", "codex", "go", "--json"])).unwrap();
    assert_eq!(json["codex"]["go"]["source"], "cache");
    assert!(json["codex"]["go"]["options"].as_array().unwrap().iter().any(|o| o["id"] == "live-a"));
    // --refresh cannot reach it, so the catalog list is the fallback.
    let offline = home.ok(&["models", "codex", "go", "--refresh"]);
    contains(&offline, "deepseek-v4.1-flash");
    contains(&offline, "[catalog:");
}

#[test]
fn opencode_api_credentials_and_typed_models() {
    let home = Home::new();
    home.write_json(
        ".local/share/opencode/auth.json",
        json!({"opencode": {"type": "api", "key": "stored-opencode"}}),
    );
    assert_eq!(home.ok(&["key", "opencode-api"]), "stored-opencode\n");
    contains(&home.ok(&["key", "list"]), "from opencode stored credential 'opencode'");
    let zen_home = Home::new();
    zen_home.write_json(
        ".local/share/opencode/auth.json",
        json!({"opencode-zen": {"type": "api", "key": "stored-zen"}}),
    );
    assert_eq!(zen_home.ok(&["key", "opencode-api"]), "stored-zen\n");
    assert_eq!(
        home.ok_with(&["key", "opencode-api"], &[("OPENCODE_ZEN_API_KEY", "zen-env")], None),
        "zen-env\n"
    );
    assert_eq!(
        home.ok_with(
            &["key", "opencode-api"],
            &[("OPENCODE_ZEN_API_KEY", "zen-env"), ("OPENCODE_API_KEY", "api-env")],
            None
        ),
        "api-env\n"
    );

    // OpenCode's model list tags every modality; only chat entries reach pickers.
    let port = serve_models_once(
        r#"{"data":[
            {"id":"claude-sonnet-5-5","name":"Claude Sonnet 5.5","type":"chat"},
            {"id":"gpt-6.1-sol","name":"GPT-6.1 Sol","type":"chat"},
            {"id":"jev-1.13","type":"decision"},
            {"id":"seedance-2.5","type":"video"},
            {"id":"gpt-transcribe","type":"transcription"},
            {"id":"gpt-live-1","type":"realtime"}
        ]}"#,
    );
    home.write(
        "catalog.toml",
        &format!(
            "[providers.api]\nmodels_url = \"http://127.0.0.1:{port}/models\"\nmodels_auth = \"none\"\n"
        ),
    );
    let out = home.ok(&["models", "codex", "api"]);
    contains(&out, "claude-sonnet-5-5");
    contains(&out, "gpt-6.1-sol");
    contains(&out, "[live]");
    for hidden in ["jev-1.13", "seedance-2.5", "gpt-transcribe", "gpt-live-1"] {
        assert!(!out.contains(hidden), "{hidden} should be filtered from:\n{out}");
    }
    let json: Value = serde_json::from_str(&home.ok(&["models", "codex", "api", "--json"])).unwrap();
    let options = json["codex"]["api"]["options"].as_array().unwrap();
    assert_eq!(options[0], json!({"id": "claude-sonnet-5-5", "label": "Claude Sonnet 5.5"}));
    assert!(options.iter().any(|option| option["id"] == "gpt-6.1-sol" && option["label"] == "GPT-6.1 Sol"));
}

#[test]
fn models_lists_options_rendered_for_each_harness() {
    let home = Home::new();
    let out = home.ok(&["models", "codex", "--catalog"]);
    contains(&out, "go");
    contains(&out, "deepseek-v4.1-flash");
    contains(&out, "kimi-k3");
    contains(&out, "openrouter");
    // The same provider slug is spelled the way the harness expects it.
    let opencode = home.ok(&["models", "opencode", "go", "--catalog"]);
    contains(&opencode, "opencode-go/deepseek-v4.1-flash");
    let opencode_api = home.ok(&["models", "opencode", "api", "--catalog"]);
    contains(&opencode_api, "opencode/claude-sonnet-5-5");
    let codex_api = home.ok(&["models", "codex", "api", "--catalog"]);
    contains(&codex_api, "gpt-6.1-sol");
    let json: Value = serde_json::from_str(&home.ok(&["models", "codex", "--json", "--catalog"])).unwrap();
    let go = &json["codex"]["go"];
    assert_eq!(go["model"], "deepseek-v4.1-flash");
    assert!(go["options"].as_array().unwrap().iter().any(|o| o["id"] == "kimi-k3"));
}

#[test]
fn models_include_the_links_own_curated_list() {
    let home = Home::new();
    // A Codex-only model, like the extra entries a user keeps in their
    // catalog for the ChatGPT app's picker.
    home.write(
        "catalog.toml",
        "[tools.codex.providers.go]\nmodels = [\n  { slug = \"kimi-k3.1-pro\", name = \"Kimi K3.1 Pro\" },\n]\n",
    );
    let listing = home.ok(&["models", "codex", "go", "--catalog"]);
    contains(&listing, "kimi-k3.1-pro");
    // The provider list still fills in the rest.
    contains(&listing, "deepseek-v4.1-flash");
    let json: Value =
        serde_json::from_str(&home.ok(&["models", "codex", "go", "--json", "--catalog"])).unwrap();
    let ids: Vec<&str> = json["codex"]["go"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.iter().filter(|id| **id == "kimi-k3.1-pro").count(), 1);
    assert!(ids.contains(&"glm-5.3"));
}

#[test]
fn model_pick_applies_to_the_current_link_and_resets() {
    let home = Home::new();
    home.ok(&["use", "codex", "go"]);
    let out = home.ok(&["model", "codex", "go", "kimi-k3"]);
    contains(&out, "kimi-k3");
    contains(&out, "(applied)");
    contains(&home.read(".codex/config.toml"), "model = \"kimi-k3\"");
    // The pick lives in the generated overrides file, not the user's catalog.
    contains(&home.read(".config/plugpanel/models.toml"), "[tools.codex.providers.go]");
    contains(&home.ok(&["models", "codex", "go", "--catalog"]), "kimi-k3  (current)");
    home.ok(&["model", "codex", "go", "--reset"]);
    contains(&home.read(".codex/config.toml"), "model = \"deepseek-v4.1-flash\"");
    assert!(!home.exists(".config/plugpanel/models.toml"));
}

#[test]
fn use_can_pick_the_model_in_one_step() {
    let home = Home::new();
    home.ok(&["use", "claude", "go", "--model", "kimi-k3"]);
    let settings = home.read_json(".claude/settings.json");
    assert_eq!(settings["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"], "kimi-k3");
    assert_eq!(settings["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"], "kimi-k3");
    assert_eq!(settings["env"]["CLAUDE_CODE_SUBAGENT_MODEL"], "kimi-k3");
}

#[test]
fn bridge_command_uses_the_catalog_key_and_rewrites_requests() {
    use std::io::{BufRead, BufReader, Read, Write};
    let home = Home::new();
    // Fake upstream: records the request and answers with an SSE frame.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let upstream = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen_clone = seen.clone();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut data = Vec::new();
            let mut buffer = [0u8; 4096];
            let mut expected = None;
            loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    break;
                }
                data.extend_from_slice(&buffer[..read]);
                if expected.is_none() {
                    if let Some(position) = data.windows(4).position(|w| w == b"\r\n\r\n") {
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
            *seen_clone.lock().unwrap() = String::from_utf8_lossy(&data).into_owned();
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 12\r\n\r\ndata: {}\n\n",
            );
        }
    });
    let mut child = home
        .command(
            &["bridge", "--port", "0", "--target", &format!("http://127.0.0.1:{upstream}")],
            &[("OPENCODE_GO_API_KEY", "real-go-key-1234")],
        )
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let port: u16 = line
        .trim()
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("no port in {line:?}"));
    // The client's x-goog-api-key is only a placeholder (Orca's case).
    let body = r#"{"contents":[{"role":"model","parts":[{"functionResponse":{"name":"x","response":{}}}]}]}"#;
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "POST /v1beta/models/deepseek-v4.1-flash:streamGenerateContent?alt=sse HTTP/1.1\r\nHost: 127.0.0.1\r\nx-goog-api-key: placeholder\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(response.contains("data: {}"), "{response}");
    let request = seen.lock().unwrap().clone();
    let lower = request.to_ascii_lowercase();
    assert!(lower.contains("x-goog-api-key: real-go-key-1234"), "{request}");
    assert!(lower.contains("x-opencode-session: ses_plugpanel_"), "{request}");
    let sent: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(sent["contents"][0]["role"], "user");
}

#[test]
fn bridge_command_maps_gemini_models_to_the_go_default() {
    use std::io::{BufRead, BufReader, Read, Write};
    let home = Home::new();
    // A picked Go model in the tracked overrides applies without restarting.
    home.write(".config/plugpanel/models.toml", "[tools.antigravity.providers.go]\nmodel = \"kimi-k3\"\n");
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let upstream = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen_clone = seen.clone();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut data = Vec::new();
            let mut buffer = [0u8; 4096];
            let mut expected = None;
            loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    break;
                }
                data.extend_from_slice(&buffer[..read]);
                if expected.is_none() {
                    if let Some(position) = data.windows(4).position(|w| w == b"\r\n\r\n") {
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
            *seen_clone.lock().unwrap() = String::from_utf8_lossy(&data).into_owned();
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 12\r\n\r\ndata: {}\n\n",
            );
        }
    });
    let mut child = home
        .command(
            &["bridge", "--port", "0", "--target", &format!("http://127.0.0.1:{upstream}")],
            &[("OPENCODE_GO_API_KEY", "real-go-key-1234")],
        )
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let port: u16 = line
        .trim()
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("no port in {line:?}"));
    let body = r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#;
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "POST /v1beta/models/gemini-3.1-pro-preview:streamGenerateContent?alt=sse HTTP/1.1\r\nHost: 127.0.0.1\r\nx-goog-api-key: placeholder\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(response.contains("data: {}"), "{response}");
    let request = seen.lock().unwrap().clone();
    let first = request.lines().next().unwrap_or_default().to_ascii_lowercase();
    assert!(first.contains("/v1beta/models/kimi-k3:streamgeneratecontent?alt=sse"), "{request}");
}

#[test]
fn bridge_command_api_uses_bearer_and_catalog_defaults() {
    use std::io::{BufRead, BufReader, Read, Write};
    let home = Home::new();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let upstream = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen_clone = seen.clone();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut data = Vec::new();
            let mut buffer = [0u8; 4096];
            let mut expected = None;
            loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    break;
                }
                data.extend_from_slice(&buffer[..read]);
                if expected.is_none() {
                    if let Some(position) = data.windows(4).position(|w| w == b"\r\n\r\n") {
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
            *seen_clone.lock().unwrap() = String::from_utf8_lossy(&data).into_owned();
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 12\r\n\r\ndata: {}\n\n",
            );
        }
    });
    // Let the catalog supply the API provider's endpoint; --provider picks it
    // and its credential (not Go's).
    home.write(
        "catalog.toml",
        &format!(
            "[settings]\nself = \"plugpanel\"\n[tools.antigravity.providers.api]\nbridge_url = \"http://127.0.0.1:{upstream}/inference/google\"\n"
        ),
    );
    let mut child = home
        .command(
            &["bridge", "--port", "0", "--provider", "api"],
            &[("OPENCODE_API_KEY", "api-key-1234"), ("OPENCODE_GO_API_KEY", "go-key-5678")],
        )
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let port: u16 = line
        .trim()
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("no port in {line:?}"));

    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(b"GET /v1beta/models?pageSize=100 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut list = String::new();
    stream.read_to_string(&mut list).unwrap();
    assert!(list.starts_with("HTTP/1.1 200 OK"), "{list}");
    let body = list.split("\r\n\r\n").nth(1).unwrap();
    let value: Value = serde_json::from_str(body).unwrap();
    let models = value["models"].as_array().unwrap();
    let sonnet = models
        .iter()
        .find(|model| model["name"] == "models/claude-sonnet-5-5")
        .unwrap_or_else(|| panic!("missing API model in {body}"));
    assert_eq!(sonnet["displayName"], "Claude Sonnet 5.5");
    assert_eq!(sonnet["description"], "OpenCode API model");

    let post_body = r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#;
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "POST /v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse HTTP/1.1\r\nHost: 127.0.0.1\r\nx-goog-api-key: placeholder\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{post_body}",
        post_body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(response.contains("data: {}"), "{response}");
    let request = seen.lock().unwrap().clone();
    let lower = request.to_ascii_lowercase();
    assert!(lower.contains("authorization: bearer api-key-1234"), "{request}");
    assert!(!lower.contains("x-goog-api-key:"), "{request}");
    assert!(!request.contains("go-key-5678"), "{request}");
    assert!(lower.contains("x-opencode-session: ses_plugpanel_"), "{request}");
    let first = request.lines().next().unwrap_or_default().to_ascii_lowercase();
    assert!(
        first.contains("/inference/google/v1beta/models/gemini-4-argon:streamgeneratecontent?alt=sse"),
        "{request}"
    );
}

// --- renaming from harness-bridge ------------------------------------------

#[test]
fn legacy_config_dir_moves_on_first_run() {
    // A home set up by the previous name: catalog and a saved key live under
    // .config/hbridge. The first plugpanel run moves both, so nothing is lost.
    let home = Home::new();
    home.write(".config/hbridge/catalog.toml", "[tools.codex.providers.go]\nmodel = \"from-the-old-name\"\n");
    home.write(".config/hbridge/keys/openrouter", "legacy-key-1234\n");
    // The sandbox pins PLUGPANEL_CATALOG; removing it exercises the default path.
    let out = home.command(&["catalog"], &[]).env_remove("PLUGPANEL_CATALOG").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["tools"]["codex"]["providers"]["go"]["model"], "from-the-old-name");
    assert!(home.exists(".config/plugpanel/catalog.toml"));
    assert!(!home.exists(".config/hbridge"));
    assert_eq!(home.ok(&["key", "get", "openrouter"]), "legacy-key-1234\n");
}

#[test]
fn legacy_catalog_env_var_is_still_read() {
    let home = Home::new();
    let old = home.write("old.toml", "[tools.codex.providers.go]\nmodel = \"from-hbridge-env\"\n");
    let out = home
        .command(&["catalog"], &[("HBRIDGE_CATALOG", &old.to_string_lossy())])
        .env_remove("PLUGPANEL_CATALOG")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["tools"]["codex"]["providers"]["go"]["model"], "from-hbridge-env");
}

#[test]
fn shims_from_the_old_name_are_replaced_and_removed() {
    let home = Home::new();
    home.write("shim-bin/ccuse", "#!/bin/sh\n# hbridge-shim\nexec hbridge use claude \"$@\"\n");
    let t = home.path("shim-bin").to_string_lossy().into_owned();
    home.ok(&["install-shims", "--dir", &t]);
    contains(&home.read("shim-bin/ccuse"), "# plugpanel-shim");
    assert!(!home.read("shim-bin/ccuse").contains("hbridge"));
    home.ok(&["uninstall-shims", "--dir", &t]);
    assert!(!home.exists("shim-bin/ccuse"));
}

#[test]
fn catalog_self_from_the_old_name_is_mapped() {
    let home = Home::new();
    home.write("catalog.toml", "[settings]\nself = \"hbridge\"\n");
    home.ok(&["use", "claude", "go"]);
    let settings = home.read_json(".claude/settings.json");
    assert_eq!(settings["apiKeyHelper"], "plugpanel key opencode-go");
}

#[test]
fn aliases_and_subscription() {
    let home = Home::new();
    assert!(home.ok(&["use", "claude", "sub"]).starts_with("claude: anthropic"));
    assert!(home.ok(&["use", "codex", "subscription"]).starts_with("codex: openai"));
    assert!(home.ok(&["use", "kilo", "or"]).starts_with("kilo: openrouter"));
    assert!(home.ok(&["use", "pi", "opencode-go"]).starts_with("pi: go"));
    for alias in ["api", "opencode-api", "zen", "console", "opencode-console"] {
        assert!(home.ok(&["use", "codex", alias]).starts_with("codex: api"), "{alias}");
    }
    contains(&home.fails(&["use", "codex", "anthropic"]), "unknown provider 'anthropic'");
}

#[test]
fn tool_aliases() {
    let home = Home::new();
    for (alias, name) in [
        ("cc", "claude"),
        ("cx", "codex"),
        ("oc", "opencode"),
        ("k", "kilo"),
        ("h", "hermes"),
        ("cp", "copilot"),
        ("agy", "antigravity"),
    ] {
        assert!(home.ok(&["use", alias, "sub"]).starts_with(&format!("{name}: ")), "{alias}");
    }
    contains(&home.fails(&["use", "nope", "go"]), "unknown tool 'nope'");
}

#[test]
fn invalid_user_catalog() {
    let home = Home::new();
    home.write("catalog.toml", "not = [valid");
    contains(&home.fails(&["status"]), "invalid TOML");
}

#[test]
fn includes_merge_before_own_keys() {
    let home = Home::new();
    home.write(
        "models.toml",
        "[tools.codex.providers.go]\nmodel = \"from-include\"\n\
         [tools.kilo.providers.go]\nmodel = \"opencode-go/from-include\"\n",
    );
    home.write(
        "catalog.toml",
        "include = [\"models.toml\", \"~/absent.toml\"]\n\
         [tools.kilo.providers.go]\nmodel = \"opencode-go/own\"\n",
    );
    let out = home.run(&["catalog"]);
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["tools"]["codex"]["providers"]["go"]["model"], "from-include");
    assert_eq!(data["tools"]["kilo"]["providers"]["go"]["model"], "opencode-go/own");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        stderr.trim(),
        format!("# sources: built-in, {}, {}", home.path("models.toml").display(), home.catalog().display())
    );
    let doctor = String::from_utf8(home.run(&["doctor"]).stdout).unwrap();
    contains(&doctor, &format!("included catalog not found: {}", home.path("absent.toml").display()));
}

#[test]
fn include_cycle() {
    let home = Home::new();
    home.write("catalog.toml", "include = [\"catalog.toml\"]\n");
    contains(&home.fails(&["status"]), "cycle");
}

#[test]
fn init_writes_a_starter_catalog_once() {
    let home = Home::new();
    std::fs::remove_file(home.catalog()).unwrap();
    let wrote = format!("wrote {}", home.catalog().display());
    assert_eq!(home.ok(&["init"]).trim(), wrote);
    contains(&home.read("catalog.toml"), "include = ");
    let again = home.run(&["init"]);
    assert_eq!(again.status.code(), Some(1));
    contains(&String::from_utf8(again.stdout).unwrap(), "already exists");
    assert_eq!(home.ok(&["init", "--force"]).trim(), wrote);
}

#[test]
fn providers_listing() {
    let home = Home::new();
    let out = home.ok(&["providers", "codex"]);
    assert_eq!(out.lines().next(), Some("codex:"));
    assert!(
        out.lines()
            .any(|l| l.split_whitespace().take(3).collect::<Vec<_>>()
                == ["openai", "gpt-5.4", "(subscription)"])
    );
    contains(&out, "aliases: opencode-go, opencode");
}

// --- credentials -----------------------------------------------------------

#[test]
fn env_beats_opencode_auth() {
    let home = Home::new();
    home.go_key();
    assert_eq!(
        home.ok_with(&["key", "opencode-go"], &[("OPENCODE_GO_API_KEY", "from-env")], None),
        "from-env\n"
    );
}

#[test]
fn opencode_auth_fallback() {
    let home = Home::new();
    home.go_key();
    assert_eq!(home.ok(&["key", "opencode-go"]), "go-secret\n");
    contains(&home.ok(&["key", "list"]), "from opencode stored credential 'opencode-go'");
}

#[test]
fn opencode_2x_account_json() {
    let home = Home::new();
    home.write_json(
        ".local/share/opencode/account.json",
        json!({
            "version": 1,
            "accounts": {
                "old": {"credential": {"type": "api", "key": "stale"}},
                "new": {"credential": {"type": "api", "key": "go-2x"}},
            },
            "active": {"opencode-go": "new"},
        }),
    );
    assert_eq!(home.ok(&["key", "opencode-go"]), "go-2x\n");
}

#[test]
fn file_and_command_sources() {
    let home = Home::new();
    home.write("k", "file-key\n");
    let root = home.root.display();
    home.write(
        "catalog.toml",
        &format!(
            "[credentials.openrouter]\n\
             sources = [{{ file = \"{root}/missing\" }}, {{ command = [\"/bin/sh\", \"-c\", \"echo cmd-key\"] }}]\n\
             [credentials.opencode-go]\n\
             sources = [{{ file = \"{root}/k\" }}, {{ command = \"echo shell-key\" }}]\n"
        ),
    );
    assert_eq!(home.ok(&["key", "openrouter"]), "cmd-key\n");
    assert_eq!(home.ok(&["key", "opencode-go"]), "file-key\n");
    std::fs::remove_file(home.path("k")).unwrap();
    assert_eq!(home.ok(&["key", "opencode-go"]), "shell-key\n");
}

#[test]
fn missing_key_lists_sources() {
    let home = Home::new();
    let err = home.fails(&["key", "openrouter"]);
    contains(&err, "no key found for credential 'openrouter'");
    contains(&err, "tried: plugpanel (");
    contains(&err, "; env OPENROUTER_API_KEY");
}

#[test]
fn unknown_credential() {
    let home = Home::new();
    contains(&home.fails(&["key", "nope"]), "unknown credential 'nope'");
}

#[test]
fn key_set_list_remove() {
    let home = Home::new();
    let out = home.ok_with(&["key", "set", "openrouter"], &[], Some("or-saved-secret-1\n"));
    contains(&out, "saved openrouter key in plugpanel");
    assert!(!out.contains("or-saved-secret-1"));
    let saved = home.path(".config/plugpanel/keys/openrouter");
    assert_eq!(std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777, 0o600);
    let env = [("OPENROUTER_API_KEY", "env-key-1234")];
    assert_eq!(home.ok_with(&["key", "get", "openrouter"], &env, None), "or-saved-secret-1\n");
    let listing = home.ok(&["key", "list"]);
    contains(&listing, "from plugpanel");
    assert!(!listing.contains("or-saved-secret-1"));
    contains(&home.ok(&["key", "remove", "openrouter"]), "removed openrouter key");
    assert_eq!(home.ok_with(&["key", "openrouter"], &env, None), "env-key-1234\n");
    contains(&home.ok(&["key", "remove", "openrouter"]), "no openrouter key saved");
}

#[test]
fn malformed_keys_are_rejected_without_echo() {
    let home = Home::new();
    for bad in ["short", "has space in it", "quo\"te-key-123", "back\\slash-key"] {
        let err = home.fails_with(&["key", "set", "openrouter"], &[], Some(&format!("{bad}\n")));
        contains(&err, "doesn't look like an API key");
        assert!(!err.contains(bad), "echoed {bad:?}");
    }
    assert!(!home.exists(".config/plugpanel/keys/openrouter"));
}

// --- run -------------------------------------------------------------------

#[test]
fn run_parsing() {
    let home = Home::new();
    let env = [("OPENROUTER_API_KEY", "k")];
    let launch = home.launch_with(&["kilo", "or", "--", "--help"], &env);
    assert_eq!(args_after_bin(&launch), ["-m", "openrouter/deepseek/deepseek-v4.1-flash", "--help"]);
    // A first argument that is not a provider belongs to the tool.
    assert_eq!(args_after_bin(&home.launch(&["kilo", "run", "hello"])), ["run", "hello"]);
    assert_eq!(args_after_bin(&home.launch(&["kilo", "default", "x"])), ["x"]);
}

#[test]
fn run_execs_the_harness() {
    let home = Home::new();
    home.fake("codex", "#!/bin/sh\necho \"codex got: $*\"\n");
    let out = home.run(&["run", "codex", "default", "--", "resume", "--last"]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "codex got: resume --last\n");
}

#[test]
fn binary_lookup_skips_shims() {
    let home = Home::new();
    exe(&home.path("shims/codex"), "#!/bin/sh\n# plugpanel-shim\nexec plugpanel run codex\n");
    let path = format!("{}:{}", home.path("shims").display(), home.env["PATH"]);
    let launch = home.launch_with(&["codex"], &[("PATH", &path)]);
    assert_eq!(launch.argv[0], home.bin().join("codex").to_string_lossy());
}

#[test]
fn missing_harness_binary() {
    let home = Home::new();
    std::fs::remove_file(home.bin().join("codex")).unwrap();
    contains(&home.fails(&["run", "--print", "codex"]), "codex: 'codex' not found on PATH");
}

// --- status / doctor -------------------------------------------------------

#[test]
fn use_and_status() {
    let home = Home::new();
    assert!(home.ok(&["use", "codex", "or"]).starts_with("codex: openrouter"));
    assert_eq!(home.status("codex").provider.as_deref(), Some("openrouter"));
}

#[test]
fn use_without_provider_prints_status() {
    let home = Home::new();
    contains(&home.ok(&["use", "claude"]), "anthropic");
    contains(&home.ok(&["use", "claude", "status"]), "anthropic");
}

#[test]
fn status_table() {
    let home = Home::new();
    std::fs::remove_file(home.bin().join("hermes")).unwrap();
    let out = home.ok(&["status"]);
    let lines: Vec<&str> = out.lines().collect();
    let names: Vec<&str> = lines.iter().map(|l| l.split_whitespace().next().unwrap()).collect();
    assert_eq!(names, ["claude", "codex", "opencode", "kilo", "pi", "hermes", "copilot", "antigravity"]);
    assert!(lines.contains(&"hermes       -            not installed"), "{out}");
    assert_eq!(lines[0], "claude       anthropic    default models");
}

#[test]
fn doctor_reports_missing_keys() {
    let home = Home::new();
    home.ok(&["use", "claude", "go"]);
    let out = home.run(&["doctor"]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    contains(&stdout, "missing  opencode-go");
    contains(&stdout, "problem  claude uses go");
}

#[test]
fn doctor_passes_when_keys_resolve() {
    let home = Home::new();
    home.go_key();
    home.ok(&["use", "claude", "go"]);
    let out = home.run_with(&["doctor"], &[("OPENROUTER_API_KEY", "or-key-123")], None);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{stdout}");
    contains(&stdout, "ok       opencode-go (from opencode stored credential 'opencode-go')");
}

#[test]
fn version() {
    let home = Home::new();
    assert_eq!(home.ok(&["--version"]).trim(), format!("plugpanel {VERSION}"));
}

// --- shims -----------------------------------------------------------------

#[test]
fn install_and_uninstall_shims() {
    let home = Home::new();
    let target = home.path("shim-bin");
    let t = target.to_string_lossy().into_owned();
    let out = home.ok(&["install-shims", "--dir", &t, "--wrap"]);
    assert!(out.starts_with("installed "));
    contains(&out, &format!("commands in {t}:"));
    let names: Vec<String> = std::fs::read_dir(&target)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    for name in [
        "ccuse",
        "cxuse",
        "ocuse",
        "kuse",
        "piuse",
        "huse",
        "cpuse",
        "claude-go",
        "claude-or",
        "claude-openrouter",
        "codex-api",
        "codex-openai",
        "claude-api",
        "kilo-go",
        "opencode-or",
        "pi-or",
        "claude",
        "codex",
        "opencode",
        "aguse",
        "antigravity",
        "agy",
        "antigravity-google",
        "antigravity-gemini",
        "antigravity-api",
        "antigravity-go",
        "antigravity-sub",
    ] {
        assert!(names.contains(&name.to_string()), "missing shim {name}");
    }
    assert_eq!(
        home.read("shim-bin/codex-go"),
        "#!/bin/sh\n# plugpanel-shim\nexec plugpanel run codex go -- \"$@\"\n"
    );
    assert_eq!(
        home.read("shim-bin/ccuse"),
        "#!/bin/sh\n# plugpanel-shim\nexec plugpanel use claude \"$@\"\n"
    );
    assert!(home.read("shim-bin/codex").ends_with("exec plugpanel run codex default -- \"$@\"\n"));
    assert_eq!(std::fs::metadata(target.join("ccuse")).unwrap().permissions().mode() & 0o111, 0o111);
    contains(&out, &format!("note: {t} is not on PATH"));

    home.write("shim-bin/mine", "keep");
    assert!(home.ok(&["uninstall-shims", "--dir", &t]).starts_with("removed "));
    let left: Vec<String> = std::fs::read_dir(&target)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["mine"]);
}

#[test]
fn install_refuses_to_clobber_foreign_files() {
    let home = Home::new();
    home.write("shim-bin/ccuse", "someone else's script");
    let t = home.path("shim-bin").to_string_lossy().into_owned();
    contains(&home.fails(&["install-shims", "--dir", &t]), "not written by plugpanel");
    home.ok(&["install-shims", "--dir", &t, "--force"]);
    contains(&home.read("shim-bin/ccuse"), "plugpanel-shim");
}

#[test]
fn install_shims_with_explicit_command() {
    let home = Home::new();
    let t = home.path("shim-bin").to_string_lossy().into_owned();
    home.ok(&["install-shims", "--dir", &t, "--command", "/opt/plugpanel/bin/plugpanel", "codex"]);
    let mut names: Vec<String> = std::fs::read_dir(home.path("shim-bin"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["codex-api", "codex-gemini", "codex-go", "codex-openai", "codex-openrouter", "codex-or", "cxuse"]
    );
    contains(&home.read("shim-bin/codex-go"), "exec /opt/plugpanel/bin/plugpanel run codex go");
}

#[test]
fn shims_end_to_end() {
    // A generated shim runs through a real shell and a real plugpanel.
    let home = Home::new();
    home.write("catalog.toml", &format!("[settings]\nself = \"{BIN}\"\n"));
    let t = home.path("shim-bin").to_string_lossy().into_owned();
    home.ok(&["install-shims", "--dir", &t]);
    let run = |args: &[&str]| {
        Command::new(home.path("shim-bin/cxuse")).args(args).env_clear().envs(&home.env).output().unwrap()
    };
    let out = run(&["go"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    contains(&String::from_utf8(out.stdout).unwrap(), "codex: go");
    contains(&String::from_utf8(run(&[]).stdout).unwrap(), "go");
}

#[test]
fn self_command_defaults_to_this_binary() {
    // With no settings.self, configs name the running plugpanel by path.
    let home = Home::new();
    home.write("catalog.toml", "");
    home.ok(&["use", "claude", "go"]);
    let helper = home.read_json(".claude/settings.json")["apiKeyHelper"].as_str().unwrap().to_string();
    assert!(helper.ends_with(" key opencode-go"), "{helper}");
    contains(&helper, "plugpanel");
}

#[test]
fn effort_command_applies_to_codex_claude_and_pi_and_resets() {
    let home = Home::new();

    // Codex: writes model_reasoning_effort and removes on --reset.
    home.ok(&["use", "codex", "go"]);
    let out = home.ok(&["effort", "codex", "go", "high"]);
    contains(&out, "effort high (applied)");
    contains(&home.read(".codex/config.toml"), "model_reasoning_effort = \"high\"");
    let show = home.ok(&["effort", "codex", "go"]);
    contains(&show, "high");
    home.ok(&["effort", "codex", "go", "--reset"]);
    assert!(!home.read(".codex/config.toml").contains("model_reasoning_effort"));

    // Claude Code: writes CLAUDE_CODE_EFFORT_LEVEL and removes on --reset.
    home.ok(&["use", "claude", "go"]);
    home.ok(&["effort", "claude", "go", "medium"]);
    assert_eq!(home.read_json(".claude/settings.json")["env"]["CLAUDE_CODE_EFFORT_LEVEL"], "medium");
    home.ok(&["effort", "claude", "go", "--reset"]);
    assert!(home.read_json(".claude/settings.json")["env"].get("CLAUDE_CODE_EFFORT_LEVEL").is_none());

    // Pi: writes defaultThinkingLevel and removes on --reset.
    home.ok(&["use", "pi", "go"]);
    home.ok(&["effort", "pi", "go", "xhigh"]);
    assert_eq!(home.read_json(".pi/agent/settings.json")["defaultThinkingLevel"], "xhigh");
    home.ok(&["effort", "pi", "go", "--reset"]);
    assert!(home.read_json(".pi/agent/settings.json").get("defaultThinkingLevel").is_none());
}
