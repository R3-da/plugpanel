//! `plugpanel ui`: the routing page's server, driven over HTTP.

// The fake harnesses are shell scripts, so these run on macOS and Linux only.
#![cfg(unix)]

mod common;

use std::time::Duration;

use common::*;
use serde_json::{json, Value};

#[test]
fn state_describes_harnesses_and_providers() {
    let mut home = Home::new();
    std::fs::remove_file(home.bin().join("kilo")).unwrap();
    home.env.insert("OPENROUTER_API_KEY".into(), "or-secret".into());
    let server = Server::start(&home);
    let response = server.request(Req::get("/api/state"));
    assert_eq!(response.status, 200);
    assert!(!response.text().contains("or-secret")); // keys never reach the page
    let state = response.json();

    let ids: Vec<&str> =
        state["tools"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["claude", "codex", "opencode", "kilo", "pi", "hermes", "copilot", "antigravity"]);
    assert_eq!(tool(&state, "kilo")["installed"], false);
    let claude = tool(&state, "claude");
    assert_eq!(claude["installed"], true);
    assert_eq!(claude["provider"], "anthropic");
    assert_eq!(claude["detail"], "default models");
    assert_eq!(claude["login"]["command"], "claude auth login");
    assert_eq!(claude["models"]["go"], "claude-haiku-5-5");
    let codex = tool(&state, "codex");
    assert_eq!(codex["label"], "Codex");
    assert_eq!(codex["supported"], json!(["openai", "go", "api", "openrouter", "gemini"]));
    assert_eq!(codex["models"]["go"], "deepseek-v4.1-flash");
    let go_options = codex["model_options"]["go"].as_array().unwrap();
    assert_eq!(go_options[0]["id"], "deepseek-v4.1-flash");
    assert!(go_options.iter().any(|o| o["id"] == "kimi-k3"));
    let opencode_go = &tool(&state, "opencode")["model_options"]["go"][0]["id"];
    assert_eq!(opencode_go, "opencode-go/deepseek-v4.1-flash");
    assert_eq!(codex["models"]["api"], "gpt-6.1-sol");
    assert_eq!(&tool(&state, "opencode")["model_options"]["api"][0]["id"], "opencode/claude-sonnet-5-5");
    assert_eq!(codex["one_shots"]["api"], "codex-api");
    assert_eq!(codex["one_shots"]["openrouter"], "codex-or");
    let antigravity = tool(&state, "antigravity");
    assert_eq!(antigravity["supported"], json!(["google", "gemini", "go", "api"]));
    assert_eq!(antigravity["switch_command"], "aguse");
    assert_eq!(antigravity["models"]["go"], "deepseek-v4.1-flash");
    assert_eq!(codex["switch_command"], "cxuse");
    assert_eq!(codex["subscription"], "openai");
    assert_eq!(codex["binary"], shown(home.bin().join("codex")));
    assert_eq!(codex["config"], shown(home.path(".codex/config.toml")));
    assert_eq!(tool(&state, "opencode")["switch_command"], "ocuse");
    assert_eq!(tool(&state, "opencode")["login"], Value::Null);
    let openrouter = provider(&state, "openrouter");
    assert_eq!(openrouter["has_key"], true);
    assert_eq!(openrouter["key_source"], "env OPENROUTER_API_KEY");
    assert_eq!(provider(&state, "go")["has_key"], false);
    assert!(!provider(&state, "go")["key_tried"].as_array().unwrap().is_empty());
    assert_eq!(provider(&state, "anthropic")["has_key"], Value::Null);
    assert_eq!(provider(&state, "go")["label"], "OpenCode Go");
    assert_eq!(provider(&state, "api")["label"], "OpenCode API");
    assert_eq!(provider(&state, "api")["has_key"], false);
    contains(
        &provider(&state, "api")["key_tried"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("; "),
        "env OPENCODE_API_KEY",
    );
    assert_eq!(state["sandbox"], home.root.to_string_lossy().as_ref());
    assert_eq!(state["version"], VERSION);
    assert_eq!(state["catalog"], json!(["built-in", shown(home.catalog())]));
    assert!(state["keystore"].as_str().unwrap().starts_with("plugpanel ("));
    assert_eq!(state["outdated_by"], Value::Null);
}

#[test]
fn state_lists_files() {
    let home = Home::new();
    let server = Server::start(&home);
    let state = server.state();
    let files = tool(&state, "kilo")["files"].as_array().unwrap().clone();
    let labels: Vec<&str> = files.iter().map(|f| f["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["config", "model state"]);
    assert_eq!(files[1]["path"], shown(home.path(".local/state/kilo/model.json")));
    assert_eq!(files[1]["exists"], false);
    let copilot: Vec<String> = tool(&state, "copilot")["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["label"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(copilot, ["config", "BYOK providers"]);
}

#[test]
fn page_requires_token() {
    let home = Home::new();
    let server = Server::start(&home);
    assert_eq!(server.request(Req::get("/").no_token()).status, 403);
    let path = format!("/?token={}", server.token);
    let page = server.request(Req::get(&path).no_token());
    assert_eq!(page.status, 200);
    assert_eq!(page.headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(page.headers["cache-control"], "no-store");
    let body = page.text();
    assert!(body.contains(&server.token));
    assert!(!body.contains("__PLUGPANEL_TOKEN__"));
    assert!(body.contains("<title>"));
}

#[test]
fn api_rejects_missing_token_and_foreign_host() {
    let home = Home::new();
    let server = Server::start(&home);
    assert_eq!(server.request(Req::get("/api/state").no_token()).status, 403);
    assert_eq!(server.request(Req::get("/api/state").host("evil.example:80")).status, 403);
    assert_eq!(
        server.request(Req::get("/api/state").host(&format!("localhost:{}", server.port))).status,
        200
    );
    assert_eq!(server.request(Req::get("/nope")).status, 404);
}

#[test]
fn use_switches_and_returns_state() {
    let home = Home::new();
    let server = Server::start(&home);
    let response = server.request(Req::post("/api/use", json!({"tool": "codex", "provider": "go"})));
    assert_eq!(response.status, 200, "{}", response.text());
    let result = response.json();
    assert!(result["message"].as_str().unwrap().starts_with("codex: go"));
    assert_eq!(tool(&result["state"], "codex")["provider"], "go");
    contains(&home.read(".codex/config.toml"), "model_provider = \"opencode_go\"");
}

#[test]
fn use_errors() {
    let home = Home::new();
    let server = Server::start(&home);
    let r = server.request(Req::post("/api/use", json!({"tool": "claude", "provider": "openai"})));
    assert_eq!(r.status, 422);
    contains(r.json()["error"].as_str().unwrap(), "unknown provider");
    std::fs::remove_file(home.bin().join("pi")).unwrap();
    let r = server.request(Req::post("/api/use", json!({"tool": "pi", "provider": "go"})));
    assert_eq!(r.status, 422);
    contains(r.json()["error"].as_str().unwrap(), "not installed");
    assert_eq!(server.request(Req::post("/api/use", json!({"oops": 1}))).status, 400);
    assert_eq!(server.request(Req::raw("/api/use", "not json")).status, 400);
    assert_eq!(server.request(Req::raw("/api/use", "{}").content_type("text/plain")).status, 415);
    let no_token = Req::post("/api/use", json!({"tool": "codex", "provider": "go"})).no_token();
    assert_eq!(server.request(no_token).status, 403);
    assert_eq!(server.request(Req::post("/api/nope", json!({}))).status, 404);
}

#[test]
fn model_pick_applies_to_the_current_link() {
    let home = Home::new();
    let server = Server::start(&home);
    // Not the current link yet: stored, config untouched.
    let response = server
        .request(Req::post("/api/model", json!({"tool": "codex", "provider": "go", "model": "kimi-k3"})));
    assert_eq!(response.status, 200, "{}", response.text());
    assert!(response.json()["message"].as_str().unwrap().contains("kimi-k3"));
    assert!(!home.exists(".codex/config.toml"));

    // Switching to it uses the picked model.
    server.request(Req::post("/api/use", json!({"tool": "codex", "provider": "go"})));
    contains(&home.read(".codex/config.toml"), "model = \"kimi-k3\"");

    // On the active link a pick applies immediately, and reset undoes it.
    let response = server
        .request(Req::post("/api/model", json!({"tool": "codex", "provider": "go", "model": "glm-5.3"})));
    assert_eq!(response.status, 200, "{}", response.text());
    contains(&home.read(".codex/config.toml"), "model = \"glm-5.3\"");
    assert_eq!(tool(&response.json()["state"], "codex")["models"]["go"], "glm-5.3");

    let response =
        server.request(Req::post("/api/model", json!({"tool": "codex", "provider": "go", "model": null})));
    assert_eq!(response.status, 200);
    contains(&home.read(".codex/config.toml"), "model = \"deepseek-v4.1-flash\"");
    assert!(!home.exists(".config/plugpanel/models.toml"));
}

#[test]
fn api_models_prefers_the_provider_list() {
    let home = Home::new();
    let port = serve_models(r#"{"data":[{"id":"live-a","name":"Live A"}]}"#);
    home.write(
        "catalog.toml",
        &format!("[providers.go]\nmodels_url = \"http://127.0.0.1:{port}/models\"\nmodels_auth = \"none\"\n"),
    );
    let server = Server::start(&home);
    let response = server.request(Req::get("/api/models?tool=codex&provider=go"));
    assert_eq!(response.status, 200, "{}", response.text());
    let body = response.json();
    assert_eq!(body["source"], "live");
    assert_eq!(body["options"][0]["id"], "live-a");

    // A provider without an endpoint falls back to the catalog list.
    let response = server.request(Req::get("/api/models?tool=codex&provider=openai"));
    assert_eq!(response.status, 200);
    let body = response.json();
    assert_eq!(body["source"], "catalog");
    assert!(body["error"].as_str().unwrap().contains("no model list endpoint"));
}

#[test]
fn key_endpoints_never_echo_the_key() {
    let home = Home::new();
    let server = Server::start(&home);
    let secret = "sk-or-test-secret-123456";
    let r = server.request(Req::post("/api/key", json!({"credential": "openrouter", "key": secret})));
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(!r.text().contains(secret));
    let data = r.json();
    assert!(data["message"].as_str().unwrap().starts_with("saved in plugpanel ("));
    let openrouter = provider(&data["state"], "openrouter");
    assert_eq!(openrouter["has_key"], true);
    assert_eq!(openrouter["key_saved"], true);
    assert!(!server.request(Req::get("/api/state")).text().contains(secret));
    let bad =
        server.request(Req::post("/api/key", json!({"credential": "openrouter", "key": "bad key here"})));
    assert_eq!(bad.status, 422);
    assert!(!bad.text().contains("bad key here"));
    let unknown = server.request(Req::post("/api/key", json!({"credential": "nope", "key": secret})));
    assert_eq!(unknown.status, 422);
    assert!(!unknown.text().contains(secret));
    let removed = server.request(Req::post("/api/key/remove", json!({"credential": "openrouter"})));
    assert_eq!(removed.status, 200);
    let data = removed.json();
    assert_eq!(data["message"], "removed");
    assert_eq!(provider(&data["state"], "openrouter")["has_key"], false);
    let again = server.request(Req::post("/api/key/remove", json!({"credential": "openrouter"})));
    assert_eq!(again.json()["message"], "nothing saved in plugpanel");
    // No file plugpanel wrote, other than its key store, holds the key.
    let mut stack = vec![home.root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if !path.components().any(|c| c.as_os_str() == "keys") {
                let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default()).into_owned();
                assert!(!text.contains(secret), "key leaked into {}", path.display());
            }
        }
    }
}

#[test]
fn login_starts_the_harness_login() {
    let home = Home::new();
    home.fake(
        "codex",
        "#!/bin/sh\n\
         if [ \"$1 $2\" = \"login status\" ]; then echo \"Not logged in\"; exit 1; fi\n\
         echo \"Open https://auth.example.test/login?x=1 to sign in\"; sleep 5\n",
    );
    let server = Server::start(&home);
    let r = server.request(Req::post("/api/login", json!({"tool": "codex"})));
    assert_eq!(r.status, 200, "{}", r.text());
    let data = r.json();
    assert_eq!(data["message"], "https://auth.example.test/login?x=1");
    let login = &tool(&data["state"], "codex")["login"];
    assert_eq!(login["running"], true);
    assert_eq!(login["command"], "codex login");
    let again = server.request(Req::post("/api/login", json!({"tool": "codex"})));
    assert_eq!(again.json()["message"], "login already in progress");
}

#[test]
fn login_that_needs_a_terminal_says_so() {
    let home = Home::new();
    home.fake("codex", "#!/bin/sh\necho 'stdin is not a terminal' >&2; exit 2\n");
    let server = Server::start(&home);
    let r = server.request(Req::post("/api/login", json!({"tool": "codex"})));
    assert_eq!(r.status, 422);
    let error = r.json()["error"].as_str().unwrap().to_string();
    contains(&error, "codex login");
    contains(&error, "stdin is not a terminal");
}

#[test]
fn login_that_fails_later_reports_why() {
    let home = Home::new();
    home.fake(
        "codex",
        "#!/bin/sh\n\
         if [ \"$1 $2\" = \"login status\" ]; then echo \"Not logged in\"; exit 1; fi\n\
         echo \"Open https://auth.example.test/x\"; sleep 3.5; echo \"A keychain cannot be found\"; exit 1\n",
    );
    let server = Server::start(&home);
    assert_eq!(server.request(Req::post("/api/login", json!({"tool": "codex"}))).status, 200);
    std::thread::sleep(Duration::from_millis(1500));
    let login = tool(&server.state(), "codex")["login"].clone();
    assert_eq!(login["running"], false);
    contains(login["error"].as_str().unwrap(), "keychain cannot be found");
}

#[test]
fn login_status_is_checked_in_the_background() {
    let home = Home::new();
    home.fake(
        "codex",
        "#!/bin/sh\n[ \"$1 $2\" = \"login status\" ] && { echo \"Logged in using ChatGPT\"; exit 0; }\nexit 0\n",
    );
    let server = Server::start(&home);
    let first = tool(&server.state(), "codex")["login"].clone();
    assert!(first["checking"] == true || first["logged_in"] == true);
    let login = eventually(10, || {
        let login = tool(&server.state(), "codex")["login"].clone();
        (login["logged_in"] == true).then_some(login)
    });
    assert_eq!(login["checking"], false);
}

#[test]
fn claude_json_login_status() {
    let home = Home::new();
    home.fake(
        "claude",
        "#!/bin/sh\n[ \"$1 $2\" = \"auth status\" ] && { echo '{\"loggedIn\": false}'; exit 0; }\nexit 0\n",
    );
    let server = Server::start(&home);
    let logged_in = eventually(10, || {
        let value = tool(&server.state(), "claude")["login"]["logged_in"].clone();
        (!value.is_null()).then_some(value)
    });
    assert_eq!(logged_in, false);
}

#[test]
fn effort_and_provider_harness_management_api() {
    let home = Home::new();
    home.fake("codex", "#!/bin/sh\nexit 0\n");
    let server = Server::start(&home);

    // Pick reasoning effort for codex on go and reset it.
    let r = server
        .request(Req::post("/api/effort", json!({"tool": "codex", "provider": "go", "effort": "high"})));
    let body = r.json();
    assert_eq!(r.status, 200, "{body}");
    assert_eq!(tool(&body["state"], "codex")["efforts"]["go"], "high");

    let r =
        server.request(Req::post("/api/effort", json!({"tool": "codex", "provider": "go", "effort": null})));
    let body = r.json();
    assert_eq!(r.status, 200, "{body}");
    assert!(tool(&body["state"], "codex")["efforts"]["go"].is_null());

    // Add a custom provider and verify it appears and is wired into codex.
    let r = server.request(Req::post(
        "/api/provider/add",
        json!({
            "id": "deepseek",
            "label": "DeepSeek",
            "description": "DeepSeek API",
            "base_url": "https://api.deepseek.com/v1",
            "env_var": "DEEPSEEK_API_KEY",
            "default_model": "deepseek-chat",
            "tools": ["codex", "pi"]
        }),
    ));
    let body = r.json();
    assert_eq!(r.status, 200, "{body}");
    assert!(body["state"]["providers"].as_array().unwrap().iter().any(|p| p["id"] == "deepseek"));
    assert!(tool(&body["state"], "codex")["supported"].as_array().unwrap().iter().any(|v| v == "deepseek"));

    // Remove the custom provider.
    let r = server.request(Req::post("/api/provider/remove", json!({"id": "deepseek"})));
    let body = r.json();
    assert_eq!(r.status, 200, "{body}");
    assert!(!body["state"]["providers"].as_array().unwrap().iter().any(|p| p["id"] == "deepseek"));

    // Remove and restore a built-in provider.
    let r = server.request(Req::post("/api/provider/remove", json!({"id": "gemini"})));
    let body = r.json();
    assert_eq!(r.status, 200, "{body}");
    assert!(!body["state"]["providers"].as_array().unwrap().iter().any(|p| p["id"] == "gemini"));
    assert!(body["state"]["disabled_providers"].as_array().unwrap().iter().any(|v| v == "gemini"));

    let r = server.request(Req::post("/api/provider/restore", json!({"id": "gemini"})));
    let body = r.json();
    assert_eq!(r.status, 200, "{body}");
    assert!(body["state"]["providers"].as_array().unwrap().iter().any(|p| p["id"] == "gemini"));
    assert!(!body["state"]["disabled_providers"].as_array().unwrap().iter().any(|v| v == "gemini"));

    // Hide a harness and re-enable it.
    let r = server.request(Req::post("/api/tool/remove", json!({"id": "kilo"})));
    let body = r.json();
    assert_eq!(r.status, 200, "{body}");
    assert!(!body["state"]["tools"].as_array().unwrap().iter().any(|t| t["id"] == "kilo"));
    assert!(body["state"]["disabled_tools"].as_array().unwrap().iter().any(|v| v == "kilo"));

    let r = server.request(Req::post("/api/tool/add", json!({"id": "kilo"})));
    let body = r.json();
    assert_eq!(r.status, 200, "{body}");
    assert!(body["state"]["tools"].as_array().unwrap().iter().any(|t| t["id"] == "kilo"));
}
