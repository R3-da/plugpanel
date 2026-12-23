//! Each harness: permanent switch, status, and one-shot launches.

// The fake harnesses are shell scripts, so these run on macOS and Linux only.
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;

use common::*;
use serde_json::{json, Value};

fn toml_of(home: &Home, rel: &str) -> toml::Table {
    home.read(rel).parse().unwrap()
}

// --- Claude Code -----------------------------------------------------------

#[test]
fn claude_switch_round_trip() {
    let home = Home::new();
    let path = home.write_json(
        ".claude/settings.json",
        json!({"model": "opus", "env": {"KEEP": "1", "ANTHROPIC_API_KEY": "stale"}}),
    );
    assert_eq!(home.ok(&["use", "cc", "go"]).trim(), format!("claude: go ({})", path.display()));
    let settings = home.read_json(".claude/settings.json");
    assert_eq!(settings["model"], "opus");
    assert_eq!(settings["env"]["KEEP"], "1");
    assert!(settings["env"].get("ANTHROPIC_API_KEY").is_none());
    assert_eq!(settings["env"]["ANTHROPIC_BASE_URL"], "https://opencode.ai/inference/go/anthropic");
    assert_eq!(settings["apiKeyHelper"], "plugpanel key opencode-go");
    assert_eq!(home.status("claude").provider.as_deref(), Some("go"));
    let text = home.read(".claude/settings.json");
    assert!(text.ends_with('\n') && text.contains("\n  \"model\": \"opus\""));

    home.ok(&["use", "claude", "anthropic"]);
    let settings = home.read_json(".claude/settings.json");
    assert_eq!(settings["env"], json!({"KEEP": "1"}));
    assert!(settings.get("apiKeyHelper").is_none());
    assert_eq!(home.status("claude").provider.as_deref(), Some("anthropic"));
}

#[test]
fn claude_drops_empty_env() {
    let home = Home::new();
    home.write_json(".claude/settings.json", json!({"env": {"ANTHROPIC_BASE_URL": "x"}}));
    home.ok(&["use", "claude", "anthropic"]);
    assert!(home.read_json(".claude/settings.json").get("env").is_none());
}

#[test]
fn claude_keeps_foreign_api_key_helper() {
    let home = Home::new();
    home.write_json(".claude/settings.json", json!({"apiKeyHelper": "my-own-helper"}));
    home.ok(&["use", "claude", "anthropic"]);
    assert_eq!(home.read_json(".claude/settings.json")["apiKeyHelper"], "my-own-helper");
}

#[test]
fn claude_unknown_base_url() {
    let home = Home::new();
    home.write_json(
        ".claude/settings.json",
        json!({"env": {"ANTHROPIC_BASE_URL": "https://elsewhere.test"}}),
    );
    let status = home.status("claude");
    assert_eq!(status.provider, None);
    assert_eq!(status.detail, "base URL https://elsewhere.test");
}

#[test]
fn claude_one_shot_injects_token() {
    let home = Home::new();
    let key = home.go_key();
    let launch = home.launch_with(&["claude", "go", "-p", "hi"], &[("ANTHROPIC_API_KEY", "inherited")]);
    assert_eq!(args_after_bin(&launch), ["-p", "hi"]);
    assert_eq!(launch.env["ANTHROPIC_AUTH_TOKEN"], key);
    assert_eq!(launch.env["ANTHROPIC_BASE_URL"], "https://opencode.ai/inference/go/anthropic");
    assert_eq!(launch.env["CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS"], "1");
    assert!(launch.unset.contains(&"ANTHROPIC_API_KEY".to_string()));
}

#[test]
fn claude_default_launch_follows_settings() {
    let home = Home::new();
    let key = home.go_key();
    home.ok(&["use", "claude", "go"]);
    assert_eq!(home.launch(&["claude"]).env["ANTHROPIC_AUTH_TOKEN"], key);
    home.ok(&["use", "claude", "anthropic"]);
    let launch = home.launch_with(&["claude"], &[("ANTHROPIC_BASE_URL", "stray")]);
    assert!(!launch.env.contains_key("ANTHROPIC_AUTH_TOKEN"));
    assert!(launch.unset.contains(&"ANTHROPIC_BASE_URL".to_string()));
}

#[test]
fn one_shot_without_key_fails() {
    let home = Home::new();
    contains(&home.fails(&["run", "--print", "claude", "openrouter"]), "no key found");
}

// --- Codex -----------------------------------------------------------------

const CODEX_CONFIG: &str = r#"# my comment
model = "gpt-5.4"
model_provider = "openai"
model_reasoning_effort = "high"
developer_instructions = """
[not a table]
model = "inside a string"
"""
model = "dup-written-by-desktop-app"

[model_providers.openrouter]
name = "OpenRouter"
base_url = "https://openrouter.ai/api/v1"
wire_api = "responses"
env_key = "OPENROUTER_API_KEY"

[tui]
theme = "dark"
"#;

fn codex(home: &Home) -> toml::Table {
    toml_of(home, ".codex/config.toml")
}

#[test]
fn codex_switch_preserves_file_and_adds_missing_provider() {
    let home = Home::new();
    let path = home.write(".codex/config.toml", CODEX_CONFIG);
    let out = home.ok(&["use", "cx", "go"]);
    assert!(
        out.starts_with(&format!("codex: go (deepseek-v4.1-flash via opencode_go, {})", path.display())),
        "{out}"
    );
    let text = home.read(".codex/config.toml");
    assert!(text.starts_with("# my comment\n"));
    let config = codex(&home);
    assert_eq!(config["model"].as_str(), Some("deepseek-v4.1-flash"));
    assert_eq!(config["model_provider"].as_str(), Some("opencode_go"));
    assert_eq!(config["model_reasoning_effort"].as_str(), Some("high"));
    assert_eq!(
        config["developer_instructions"].as_str(),
        Some("[not a table]\nmodel = \"inside a string\"\n")
    );
    assert_eq!(config["tui"]["theme"].as_str(), Some("dark"));
    let go = &config["model_providers"]["opencode_go"];
    assert_eq!(go["name"].as_str(), Some("OpenCode Go"));
    assert_eq!(go["base_url"].as_str(), Some("https://opencode.ai/zen/go/v1"));
    assert_eq!(go["wire_api"].as_str(), Some("responses"));
    assert_eq!(go["auth"]["command"].as_str(), Some("plugpanel"));
    assert_eq!(go["auth"]["args"].as_array().unwrap().len(), 2);
    assert_eq!(home.status("codex").provider.as_deref(), Some("go"));

    home.ok(&["use", "codex", "openrouter"]);
    let config = codex(&home);
    // The user's own table is left alone.
    assert_eq!(config["model_providers"]["openrouter"]["env_key"].as_str(), Some("OPENROUTER_API_KEY"));
    assert!(config["model_providers"]["openrouter"].get("auth").is_none());
    assert_eq!(home.read(".codex/config.toml").matches("[model_providers.opencode_go]").count(), 1);

    home.ok(&["use", "codex", "sub"]);
    let config = codex(&home);
    assert_eq!(config["model"].as_str(), Some("gpt-5.4"));
    assert_eq!(config["model_provider"].as_str(), Some("openai"));
    assert_eq!(home.status("codex").detail, "gpt-5.4");
}

#[test]
fn codex_creates_config_when_missing() {
    let home = Home::new();
    home.ok(&["use", "codex", "go"]);
    assert_eq!(codex(&home)["model_provider"].as_str(), Some("opencode_go"));
}

#[test]
fn codex_status_defaults_to_subscription() {
    let home = Home::new();
    let status = home.status("codex");
    assert_eq!(status.provider.as_deref(), Some("openai"));
    assert_eq!(status.detail, "default model");
}

#[test]
fn codex_invalid_config_is_reported() {
    let home = Home::new();
    home.write(".codex/config.toml", "model = [broken\n");
    contains(&home.ok(&["status", "codex"]), "invalid TOML");
}

#[test]
fn codex_one_shot_flags_precede_subcommand() {
    let home = Home::new();
    home.go_key();
    let launch =
        home.launch_with(&["codex", "go", "exec", "hi"], &[("OPENAI_API_KEY", "would-beat-the-login")]);
    let argv = args_after_bin(&launch);
    assert_eq!(&argv[argv.len() - 2..], ["exec", "hi"]);
    let m = argv.iter().position(|a| *a == "-m").unwrap();
    assert_eq!(argv[m + 1], "deepseek-v4.1-flash");
    assert!(argv.contains(&"model_provider=opencode_go"));
    let inline = argv.iter().find(|a| a.starts_with("model_providers.opencode_go=")).unwrap();
    contains(inline, "base_url = \"https://opencode.ai/zen/go/v1\"");
    contains(inline, "auth = { command = \"plugpanel\", args = [\"key\", \"opencode-go\"] }");
    assert!(launch.unset.contains(&"OPENAI_API_KEY".to_string()));
    assert!(!home.exists(".codex/config.toml"));
}

#[test]
fn codex_one_shot_uses_existing_provider_table() {
    let home = Home::new();
    home.write(".codex/config.toml", CODEX_CONFIG);
    let launch = home.launch_with(&["codex", "or"], &[("OPENROUTER_API_KEY", "k-123456")]);
    assert_eq!(
        args_after_bin(&launch),
        ["-c", "model_provider=openrouter", "-m", "deepseek/deepseek-v4.1-flash"]
    );
}

#[test]
fn codex_default_launch_unsets_api_keys() {
    let home = Home::new();
    let launch = home.launch_with(&["codex", "resume"], &[("CODEX_API_KEY", "x")]);
    assert_eq!(args_after_bin(&launch), ["resume"]);
    assert!(launch.unset.contains(&"CODEX_API_KEY".to_string()));
}

fn codex_bundled() -> Value {
    json!({"models": [
        {"slug": "gpt-new", "display_name": "New", "visibility": "list", "priority": 1,
         "upgrade": null, "service_tiers": [{"id": "priority"}], "tool_mode": "code_mode_only"},
        {"slug": "gpt-old", "display_name": "Old", "visibility": "list", "priority": 2,
         "upgrade": {"model": "gpt-new"}, "service_tiers": [{"id": "priority"}],
         "default_service_tier": "priority", "tool_mode": null, "context_window": 272000},
        {"slug": "hidden", "display_name": "Hidden", "visibility": "hide", "priority": 3},
    ]})
}

/// A fake codex whose `debug models --bundled` prints codex_bundled().
fn codex_debug(home: &Home) {
    let bundled = home.write_json("bundled.json", codex_bundled());
    home.fake(
        "codex",
        &format!(
            "#!/bin/sh\n[ \"$1 $2 $3\" = \"debug models --bundled\" ] && cat {}\nexit 0\n",
            bundled.display()
        ),
    );
}

#[test]
fn codex_provider_models_become_the_picker_catalog() {
    let home = Home::new();
    codex_debug(&home);
    home.write(".codex/config.toml", CODEX_CONFIG);
    home.ok(&["use", "codex", "go"]);
    assert_eq!(codex(&home)["model_catalog_json"].as_str(), Some("~/.codex/plugpanel-models-go.json"));
    let models = home.read_json(".codex/plugpanel-models-go.json")["models"].as_array().unwrap().clone();
    assert_eq!(models[0]["slug"], "deepseek-v4.1-flash"); // `model` first
    assert_eq!(models[0]["display_name"], "DeepSeek V4.1 Flash");
    assert_eq!(models[1]["slug"], "deepseek-v4-pro");
    assert_eq!(models[2]["slug"], "kimi-k3");
    for (i, m) in models.iter().enumerate() {
        assert_eq!(m["priority"], json!(i + 1));
        assert_eq!(m["visibility"], "list");
    }
    // Shaped like the last listed bundled model, minus OpenAI-only fields.
    assert_eq!(models[0]["context_window"], 272000);
    assert_eq!(models[0]["upgrade"], Value::Null);
    assert_eq!(models[0]["service_tiers"], json!([]));
    assert_eq!(models[0]["default_service_tier"], Value::Null);
    assert_eq!(models[0]["description"], "via OpenCode Go");
    assert!(models[0].get("additional_speed_tiers").is_none()); // only reset when present

    home.ok(&["use", "codex", "openrouter"]);
    assert_eq!(
        codex(&home)["model_catalog_json"].as_str(),
        Some("~/.codex/plugpanel-models-openrouter.json")
    );
    assert_eq!(home.read(".codex/config.toml").matches("model_catalog_json").count(), 1);

    home.ok(&["use", "codex", "sub"]);
    assert!(codex(&home).get("model_catalog_json").is_none());
    contains(&home.read(".codex/config.toml"), "# my comment");
}

#[test]
fn codex_keeps_a_users_own_model_catalog() {
    let home = Home::new();
    codex_debug(&home);
    home.write(".codex/config.toml", &format!("model_catalog_json = \"/etc/mine.json\"\n{CODEX_CONFIG}"));
    home.ok(&["use", "codex", "openai"]);
    assert_eq!(codex(&home)["model_catalog_json"].as_str(), Some("/etc/mine.json"));
}

#[test]
fn codex_replaces_a_catalog_from_the_old_name() {
    let home = Home::new();
    codex_debug(&home);
    home.write(
        ".codex/config.toml",
        &format!("model_catalog_json = \"~/.codex/hbridge-models-go.json\"\n{CODEX_CONFIG}"),
    );
    // A provider without a models list drops the line the old name wrote.
    home.ok(&["use", "codex", "sub"]);
    assert!(codex(&home).get("model_catalog_json").is_none());
}

#[test]
fn codex_switch_survives_a_codex_without_catalog_dump() {
    let home = Home::new();
    contains(&home.ok(&["use", "codex", "go"]), "model list not written");
    let config = codex(&home);
    assert_eq!(config["model_provider"].as_str(), Some("opencode_go"));
    assert!(config.get("model_catalog_json").is_none());
}

#[test]
fn codex_one_shot_passes_its_catalog() {
    let home = Home::new();
    home.go_key();
    codex_debug(&home);
    let launch = home.launch(&["codex", "go", "exec", "hi"]);
    assert!(args_after_bin(&launch).contains(&"model_catalog_json=\"~/.codex/plugpanel-models-go.json\""));
    assert!(!home.exists(".codex/config.toml"));
}

#[test]
fn codex_one_shot_subscription_restores_stock_catalog() {
    let home = Home::new();
    codex_debug(&home);
    home.ok(&["use", "codex", "go"]);
    let launch = home.launch(&["codex", "openai", "exec", "hi"]);
    assert!(args_after_bin(&launch).contains(&"model_catalog_json=\"~/.codex/plugpanel-models-openai.json\""));
    assert_eq!(home.read_json(".codex/plugpanel-models-openai.json"), codex_bundled());
}

// --- OpenCode --------------------------------------------------------------

#[test]
fn opencode_switch_updates_config_and_recent() {
    let home = Home::new();
    let config = home
        .write_json(".config/opencode/opencode.json", json!({"model": "openai/gpt-5.4", "mcp": {"x": {}}}));
    home.write_json(
        ".local/state/opencode/model.json",
        json!({"recent": [{"providerID": "openai", "modelID": "gpt-5.4"}], "favorite": []}),
    );
    let out = home.ok(&["use", "oc", "go"]);
    assert_eq!(out.trim(), format!("opencode: go (opencode-go/deepseek-v4.1-flash, {})", config.display()));
    assert_eq!(
        home.read_json(".config/opencode/opencode.json"),
        json!({"model": "opencode-go/deepseek-v4.1-flash", "mcp": {"x": {}}, "small_model": "opencode-go/glm-5.3-flash"})
    );
    let saved = home.read_json(".local/state/opencode/model.json");
    assert!(saved.get("model").is_none()); // Kilo-only key
    assert_eq!(saved["favorite"], json!([]));
    let recent: Vec<&str> =
        saved["recent"].as_array().unwrap().iter().map(|r| r["providerID"].as_str().unwrap()).collect();
    assert_eq!(recent, ["opencode-go", "openai"]);
    assert_eq!(saved["variant"], json!({"opencode-go/deepseek-v4.1-flash": "default"}));
    let status = home.status("opencode");
    assert_eq!(status.provider.as_deref(), Some("go"));
    assert_eq!(status.detail, "opencode-go/deepseek-v4.1-flash");
}

#[test]
fn opencode_new_config_is_jsonc() {
    let home = Home::new();
    home.ok(&["use", "opencode", "go"]);
    assert_eq!(home.read_json(".config/opencode/opencode.jsonc")["model"], "opencode-go/deepseek-v4.1-flash");
}

const OPENCODE_SERVICE_FAKE: &str = r#"#!/bin/sh
echo "$*" >> "$(dirname "$0")/opencode.calls"
case "$*" in
  "service status") echo http://127.0.0.1:4096 ;;
  "api debug.location.list") echo '[{"directory": "/w/orca space"}, {"directory": "/w/b"}]' ;;
esac
"#;

#[test]
fn opencode_switch_reloads_running_service() {
    let home = Home::new();
    home.fake("opencode", OPENCODE_SERVICE_FAKE);
    contains(&home.ok(&["use", "opencode", "openrouter"]), "reloaded 2 open folders in the running server");
    let calls = home.read("bin/opencode.calls");
    let calls: Vec<&str> = calls.lines().collect();
    assert!(calls.contains(&"api POST /api/location/reload?location%5Bdirectory%5D=/w/orca%20space"));
    assert!(calls.contains(&"api POST /api/location/reload?location%5Bdirectory%5D=/w/b"));
}

#[test]
fn opencode_switch_never_starts_a_service() {
    let home = Home::new();
    assert!(!home.ok(&["use", "opencode", "go"]).contains("reloaded"));
}

#[test]
fn opencode_status_prefers_config_over_recent() {
    let home = Home::new();
    home.write_json(".config/opencode/opencode.jsonc", json!({"model": "openrouter/minimax/minimax-m3"}));
    home.write_json(
        ".local/state/opencode/model.json",
        json!({"recent": [{"providerID": "opencode-go", "modelID": "glm-5.3"}]}),
    );
    let status = home.status("opencode");
    assert_eq!(status.provider.as_deref(), Some("openrouter"));
    assert_eq!(status.detail, "openrouter/minimax/minimax-m3");
}

#[test]
fn opencode_status_reads_2x_model_object() {
    let home = Home::new();
    home.write_json(
        ".config/opencode/opencode.jsonc",
        json!({"model": {"providerID": "opencode-go", "model": "kimi-k3"}}),
    );
    let status = home.status("opencode");
    assert_eq!(status.provider.as_deref(), Some("go"));
    assert_eq!(status.detail, "opencode-go/kimi-k3");
}

#[test]
fn opencode_subscription_is_opencode_go() {
    let home = Home::new();
    assert!(home.ok(&["use", "opencode", "sub"]).starts_with("opencode: go"));
    contains(&home.fails(&["use", "opencode", "openai"]), "unknown provider 'openai'");
    contains(&home.fails(&["login", "opencode"]), "has no login command");
}

#[test]
fn opencode_one_shot_uses_inline_config() {
    let home = Home::new();
    let key = home.go_key();
    let launch = home
        .launch_with(&["opencode", "go", "run", "x"], &[("OPENCODE_CONFIG_CONTENT", "{\"theme\": \"x\"}")]);
    assert_eq!(args_after_bin(&launch), ["run", "x"]); // 1.x: no --standalone
    let inline: Value = serde_json::from_str(&launch.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
    assert_eq!(
        inline,
        json!({"theme": "x", "model": "opencode-go/deepseek-v4.1-flash", "small_model": "opencode-go/glm-5.3-flash"})
    );
    assert_eq!(launch.env["OPENCODE_API_KEY"], key);
}

#[test]
fn opencode_2x_one_shot_runs_standalone() {
    let home = Home::new();
    home.go_key();
    home.fake("opencode", "#!/bin/sh\necho '  --standalone   Run with a private server'\n");
    assert_eq!(args_after_bin(&home.launch(&["opencode", "go", "run", "x"])), ["--standalone", "run", "x"]);
}

#[test]
fn opencode_configured_path_and_comments() {
    let home = Home::new();
    home.write(
        "catalog.toml",
        &format!(
            "[settings]\nself = \"plugpanel\"\n[tools.opencode]\nconfig = \"{}/oc/opencode.json\"\n",
            home.root.display()
        ),
    );
    home.write(".config/opencode/opencode.jsonc", "{\n  // keep me\n  \"mcp\": {}\n}\n");
    home.ok(&["use", "opencode", "go"]);
    assert_eq!(home.read_json("oc/opencode.json")["model"], "opencode-go/deepseek-v4.1-flash");
    contains(&home.read(".config/opencode/opencode.jsonc"), "// keep me");
}

// --- Kilo ------------------------------------------------------------------

#[test]
fn kilo_switch_updates_config_and_state() {
    let home = Home::new();
    home.write_json(".config/kilo/kilo.jsonc", json!({"model": "openai/gpt-5.4", "mcp": {"x": {}}}));
    home.ok(&["use", "k", "go"]);
    let data = home.read_json(".config/kilo/kilo.jsonc");
    assert_eq!(data["model"], "opencode-go/deepseek-v4.1-flash");
    assert_eq!(data["small_model"], "opencode-go/glm-5.3-flash");
    assert_eq!(data["mcp"], json!({"x": {}}));
    let state = home.read_json(".local/state/kilo/model.json");
    assert_eq!(
        state["model"]["code"],
        json!({"providerID": "opencode-go", "modelID": "deepseek-v4.1-flash"})
    );
    assert_eq!(state["recent"][0]["providerID"], "opencode-go");
    let status = home.status("kilo");
    assert_eq!(status.provider.as_deref(), Some("go"));
    assert_eq!(status.detail, "opencode-go/deepseek-v4.1-flash");
}

#[test]
fn kilo_jsonc_comments_are_backed_up() {
    let home = Home::new();
    let config = home.write(
        ".config/kilo/kilo.jsonc",
        "{\n  // keep me\n  \"model\": \"openai/gpt-5.4\", \"url\": \"http://x//y\", /* block */\n}\n",
    );
    let out = home.ok(&["use", "kilo", "openrouter"]);
    contains(&out, &format!("comments were dropped, original kept at {}.bak", config.display()));
    contains(&home.read(".config/kilo/kilo.jsonc.bak"), "// keep me");
    let data = home.read_json(".config/kilo/kilo.jsonc");
    assert_eq!(data["url"], "http://x//y");
    assert!(data["model"].as_str().unwrap().starts_with("openrouter/"));
}

#[test]
fn kilo_status_recognises_other_models_by_prefix() {
    let home = Home::new();
    home.write_json(
        ".local/state/kilo/model.json",
        json!({"model": {"code": {"providerID": "opencode-go", "modelID": "glm-5.3"}}}),
    );
    let status = home.status("kilo");
    assert_eq!(status.provider.as_deref(), Some("go"));
    assert_eq!(status.detail, "opencode-go/glm-5.3");
}

#[test]
fn kilo_one_shot() {
    let home = Home::new();
    home.write_json(
        ".local/share/opencode/auth.json",
        json!({"openrouter": {"type": "api", "key": "or-key"}}),
    );
    let launch = home.launch(&["kilo", "openrouter", "run", "x"]);
    assert_eq!(args_after_bin(&launch), ["-m", "openrouter/deepseek/deepseek-v4.1-flash", "run", "x"]);
    assert_eq!(launch.env["OPENROUTER_API_KEY"], "or-key");
}

// --- Pi --------------------------------------------------------------------

#[test]
fn pi_switch_and_one_shot() {
    let home = Home::new();
    let key = home.go_key();
    home.write_json(".pi/agent/settings.json", json!({"theme": "dark"}));
    home.ok(&["use", "pi", "go"]);
    assert_eq!(
        home.read_json(".pi/agent/settings.json"),
        json!({"theme": "dark", "defaultProvider": "opencode-go", "defaultModel": "deepseek-v4.1-flash",
               "enabledModels": ["opencode-go/deepseek-v4.1-flash"]})
    );
    assert_eq!(home.status("pi").provider.as_deref(), Some("go"));
    let launch = home.launch(&["pi", "go"]);
    assert_eq!(
        args_after_bin(&launch),
        [
            "--provider",
            "opencode-go",
            "--models",
            "opencode-go/deepseek-v4.1-flash",
            "--model",
            "deepseek-v4.1-flash",
            "--api-key",
            key
        ]
    );
    assert_eq!(launch.env["OPENCODE_API_KEY"], key);
}

#[test]
fn pi_subscription_one_shot_drops_other_keys() {
    let home = Home::new();
    let launch = home.launch_with(&["pi", "openai"], &[("OPENROUTER_API_KEY", "x")]);
    assert!(!launch.argv.contains(&"--api-key".to_string()));
    assert!(launch.unset.contains(&"OPENROUTER_API_KEY".to_string()));
}

#[test]
fn pi_default_launch_exports_available_keys() {
    let home = Home::new();
    let key = home.go_key();
    let launch = home.launch(&["pi"]);
    assert!(args_after_bin(&launch).is_empty());
    assert_eq!(launch.env["OPENCODE_API_KEY"], key);
}

// --- Hermes ----------------------------------------------------------------

#[test]
fn hermes_uses_its_own_config_command() {
    let home = Home::new();
    let env = [("OPENROUTER_API_KEY", "or-key")];
    assert_eq!(
        home.ok_with(&["use", "h", "openrouter"], &env, None).trim(),
        "hermes: openrouter (openrouter/deepseek/deepseek-v4.1-flash)"
    );
    assert_eq!(home.read(".hermes/fake/model.provider"), "openrouter");
    assert_eq!(home.read(".hermes/fake/model.default"), "deepseek/deepseek-v4.1-flash");
    assert_eq!(home.status("hermes").provider.as_deref(), Some("openrouter"));
    let launch = home.launch_with(&["hermes", "openrouter", "chat"], &env);
    assert_eq!(
        args_after_bin(&launch),
        ["--provider", "openrouter", "-m", "deepseek/deepseek-v4.1-flash", "chat"]
    );
}

#[test]
fn hermes_failure_is_reported() {
    let home = Home::new();
    home.fake("hermes", "#!/bin/sh\necho 'bad key path' >&2\nexit 3\n");
    contains(
        &home.fails(&["use", "hermes", "go"]),
        "hermes config set model.provider opencode-go failed: bad key path",
    );
}

// --- GitHub Copilot --------------------------------------------------------

#[test]
fn copilot_switch_round_trip() {
    let home = Home::new();
    home.write_json(".copilot/settings.json", json!({"theme": "auto"}));
    home.ok(&["use", "cp", "go"]);
    assert_eq!(
        home.read_json(".copilot/settings.json"),
        json!({"theme": "auto", "model": "opencode-go/deepseek-v4.1-flash"})
    );
    let registry = home.read_json(".copilot/providers.json");
    assert_eq!(
        registry["providers"],
        json!([{"name": "opencode-go", "type": "openai", "baseUrl": "https://opencode.ai/zen/go/v1",
                "wireApi": "completions", "apiKeyCommand": "plugpanel key opencode-go"}])
    );
    assert_eq!(registry["models"], json!([{"id": "deepseek-v4.1-flash", "provider": "opencode-go"}]));
    let status = home.status("copilot");
    assert_eq!(status.provider.as_deref(), Some("go"));
    assert_eq!(status.detail, "opencode-go/deepseek-v4.1-flash");

    home.ok(&["use", "copilot", "sub"]);
    assert_eq!(home.read_json(".copilot/settings.json")["model"], "auto");
    assert_eq!(home.read_json(".copilot/providers.json"), registry); // BYOK entries stay
    let status = home.status("copilot");
    assert_eq!(status.provider.as_deref(), Some("github"));
    assert_eq!(status.detail, "auto");
}

#[test]
fn copilot_keeps_existing_provider_entry() {
    let home = Home::new();
    let mine =
        json!({"name": "openrouter", "type": "openai", "baseUrl": "https://example.test/v1", "apiKey": "x"});
    home.write_json(".copilot/providers.json", json!({"providers": [mine.clone()], "models": []}));
    home.ok(&["use", "copilot", "openrouter"]);
    let registry = home.read_json(".copilot/providers.json");
    assert_eq!(registry["providers"], json!([mine]));
    assert_eq!(registry["models"], json!([{"id": "deepseek/deepseek-v4.1-flash", "provider": "openrouter"}]));
}

#[test]
fn copilot_one_shot_leaves_config_alone() {
    let home = Home::new();
    let env = [("OPENROUTER_API_KEY", "or-key"), ("COPILOT_PROVIDER_BASE_URL", "https://stale.test")];
    let launch = home.launch_with(&["copilot", "openrouter", "-p", "hi"], &env);
    assert_eq!(args_after_bin(&launch), ["--model", "openrouter/deepseek/deepseek-v4.1-flash", "-p", "hi"]);
    assert!(launch.unset.contains(&"COPILOT_PROVIDER_BASE_URL".to_string()));
    assert!(!home.exists(".copilot/providers.json"));
    let registry: Value =
        serde_json::from_str(&std::fs::read_to_string(&launch.env["COPILOT_PROVIDERS_CONFIG"]).unwrap())
            .unwrap();
    assert_eq!(registry["providers"][0]["apiKeyCommand"], "plugpanel key openrouter");

    let sub = home.launch(&["copilot", "github"]);
    assert_eq!(args_after_bin(&sub), ["--model", "auto"]);
    assert!(!sub.env.contains_key("COPILOT_PROVIDERS_CONFIG"));
}

#[test]
fn copilot_hand_picked_hosted_model_counts_as_subscription() {
    let home = Home::new();
    home.write_json(".copilot/settings.json", json!({"model": "claude-sonnet-4.6"}));
    let status = home.status("copilot");
    assert_eq!(status.provider.as_deref(), Some("github"));
    assert_eq!(status.detail, "claude-sonnet-4.6");
}

#[test]
fn copilot_key_command_is_portable_across_homes() {
    let home = Home::new();
    home.write(
        "catalog.toml",
        &format!("[settings]\nself = \"{}/.nix-profile/bin/plugpanel\"\n", home.root.display()),
    );
    home.ok(&["use", "copilot", "go"]);
    assert_eq!(
        home.read_json(".copilot/providers.json")["providers"][0]["apiKeyCommand"],
        "$HOME/.nix-profile/bin/plugpanel key opencode-go"
    );
}

// --- Antigravity -----------------------------------------------------------

#[test]
fn antigravity_switch_round_trip() {
    let home = Home::new();
    let path = home.write_json(".gemini/antigravity-cli/settings.json", json!({"showThinking": true}));
    let out = home.ok(&["use", "antigravity", "gemini"]);
    assert_eq!(out.trim(), format!("antigravity: gemini (Gemini 4 Neon (High), {})", path.display()));
    let settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert_eq!(settings["showThinking"], true);
    assert_eq!(settings["modelProvider"], "gemini");
    assert_eq!(settings["model"], "Gemini 4 Neon (High)");
    let status = home.status("antigravity");
    assert_eq!(status.provider.as_deref(), Some("gemini"));
    assert_eq!(status.detail, "Gemini 4 Neon (High)");

    // A different model for that link applies at once; settings keys we do
    // not own stay put.
    home.ok(&["model", "antigravity", "gemini", "Gemini 4 Carbon (High)"]);
    assert_eq!(home.read_json(".gemini/antigravity-cli/settings.json")["model"], "Gemini 4 Carbon (High)");

    // Back to the signed-in Google account: modelProvider is removed.
    home.ok(&["use", "agy", "sub"]);
    let settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert!(settings.get("modelProvider").is_none());
    assert_eq!(settings["model"], "Gemini Helium (High)");
    assert_eq!(settings["showThinking"], true);
    let status = home.status("antigravity");
    assert_eq!(status.provider.as_deref(), Some("google"));
    assert_eq!(status.detail, "Gemini Helium (High)");
}

#[test]
fn antigravity_one_shot_overrides_settings_and_injects_key() {
    let home = Home::new();
    home.write_json(".gemini/antigravity-cli/settings.json", json!({"modelProvider": "gemini"}));
    // No key: a gemini one-shot refuses before launching.
    contains(
        &home.fails(&["run", "--print", "antigravity", "gemini", "-p", "hi"]),
        "no key found for credential 'gemini'",
    );
    // A saved key is injected into the launch; the settings file is untouched.
    home.ok_with(&["key", "set", "gemini"], &[], Some("gem-key-1234\n"));
    let launch = home.launch(&["antigravity", "gemini", "-p", "hi"]);
    assert_eq!(
        args_after_bin(&launch),
        ["--settings", "{\"modelProvider\":\"gemini\"}", "--model", "Gemini 4 Neon (High)", "-p", "hi",]
    );
    assert_eq!(launch.env.get("GEMINI_API_KEY").map(String::as_str), Some("gem-key-1234"));
    // A google one-shot forces sign-in even over an API-key settings file.
    let launch = home.launch(&["antigravity", "sub", "-p", "hi"]);
    assert_eq!(
        args_after_bin(&launch),
        ["--settings", "{\"modelProvider\":\"\"}", "--model", "Gemini Helium (High)", "-p", "hi",]
    );
    assert!(!launch.env.contains_key("GEMINI_API_KEY"));
    assert_eq!(home.read_json(".gemini/antigravity-cli/settings.json")["modelProvider"], "gemini");
}

#[test]
fn antigravity_go_mode_writes_api_key_settings_and_state() {
    let home = Home::new();
    home.write_json(
        ".gemini/antigravity-cli/settings.json",
        json!({
            "showThinking": true,
            "customModelsConfig": {"customModels": {"mine": {"modelId": "mine"}}},
        }),
    );
    home.ok(&["use", "antigravity", "go"]);
    // Api-key mode in the CLI settings file so the CLI sees Go's models and
    // selects the configured Go model; the state file records the mode for
    // plugpanel. Any app settings we wrote earlier are removed so Gemini.app
    // stays on its working Google account.
    let settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert_eq!(settings["modelProvider"], "gemini");
    assert_eq!(settings["model"], "deepseek-v4.1-flash");
    assert_eq!(settings["showThinking"], true);
    let custom = &settings["customModelsConfig"]["customModels"];
    assert_eq!(custom["deepseek-v4.1-flash"]["modelName"], "gemini-api://deepseek-v4.1-flash");
    assert_eq!(custom["kimi-k3"]["modelId"], "kimi-k3");
    assert!(custom.get("mine").is_some());
    assert!(!home.exists(".gemini/antigravity/settings.json"));
    assert!(home.exists(".config/plugpanel/antigravity.state"));
    let status = home.status("antigravity");
    assert_eq!(status.provider.as_deref(), Some("go"));
    assert_eq!(status.detail, "deepseek-v4.1-flash");

    // Picking another Go model for the link applies at once.
    home.ok(&["model", "antigravity", "go", "kimi-k3"]);
    assert_eq!(home.status("antigravity").detail, "kimi-k3");
    assert_eq!(home.read_json(".gemini/antigravity-cli/settings.json")["model"], "kimi-k3");

    // Switching to Gemini keeps api-key mode, refreshes the built-in model
    // and removes Go's custom entries while keeping the user's.
    home.ok(&["use", "antigravity", "gemini"]);
    let settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert_eq!(settings["modelProvider"], "gemini");
    assert_eq!(settings["model"], "Gemini 4 Neon (High)");
    assert!(settings["customModelsConfig"]["customModels"].get("deepseek-v4.1-flash").is_none());
    assert!(settings["customModelsConfig"]["customModels"].get("mine").is_some());
    assert!(!home.exists(".gemini/antigravity/settings.json"));
    assert!(!home.exists(".config/plugpanel/antigravity.state"));
    assert_eq!(home.status("antigravity").provider.as_deref(), Some("gemini"));
}

#[test]
fn antigravity_go_mode_cleans_up_legacy_settings() {
    // An older plugpanel wrote Go's custom models and modelProvider into
    // settings.json with no state file; status still reports Go and the next
    // switch keeps the freshest entries.
    let home = Home::new();
    let settings = json!({
        "modelProvider": "gemini",
        "customModelsConfig": {"customModels": {
            "deepseek-v4.1-flash": {
                "modelId": "deepseek-v4.1-flash",
                "modelName": "gemini-api://deepseek-v4.1-flash",
                "label": "deepseek-v4.1-flash",
                "apiProvider": "API_PROVIDER_GOOGLE_GEMINI",
            },
            "mine": {"modelId": "mine"},
        }},
    });
    home.write_json(".gemini/antigravity-cli/settings.json", settings);
    home.write_json(
        ".gemini/antigravity/settings.json",
        json!({
            "modelProvider": "gemini",
            "model": "deepseek-v4.1-flash",
            "customModelsConfig": {"customModels": {
                "deepseek-v4.1-flash": {
                    "modelId": "deepseek-v4.1-flash",
                    "modelName": "gemini-api://deepseek-v4.1-flash",
                    "label": "deepseek-v4.1-flash",
                    "apiProvider": "API_PROVIDER_GOOGLE_GEMINI",
                },
            }},
        }),
    );
    assert_eq!(home.status("antigravity").provider.as_deref(), Some("go"));
    home.ok(&["use", "antigravity", "google"]);
    let settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert!(settings.get("modelProvider").is_none());
    assert_eq!(settings["model"], "Gemini Helium (High)");
    assert!(settings["customModelsConfig"]["customModels"].get("deepseek-v4.1-flash").is_none());
    assert!(settings["customModelsConfig"]["customModels"].get("mine").is_some());
    assert!(!home.exists(".gemini/antigravity/settings.json"));
}

#[test]
fn antigravity_go_launch_starts_the_bridge_and_passes_custom_models() {
    let home = Home::new();
    let env = [("OPENCODE_GO_API_KEY", "go-key-1234")];
    let launch = home.launch_with(&["antigravity", "go", "-p", "hi"], &env);
    let argv = args_after_bin(&launch);
    assert_eq!(argv[0], "--settings");
    let settings: Value = serde_json::from_str(argv[1]).unwrap();
    assert_eq!(settings["modelProvider"], "gemini");
    assert_eq!(
        settings["customModelsConfig"]["customModels"]["deepseek-v4.1-flash"]["modelName"],
        "gemini-api://deepseek-v4.1-flash"
    );
    assert_eq!(settings["customModelsConfig"]["customModels"]["kimi-k3"]["modelId"], "kimi-k3");
    assert_eq!(&argv[2..], ["--model", "deepseek-v4.1-flash", "-p", "hi"]);
    assert_eq!(launch.env.get("GEMINI_API_KEY").map(String::as_str), Some("go-key-1234"));
    let base = launch.env.get("GOOGLE_GEMINI_BASE_URL").expect("bridge URL");
    assert!(base.starts_with("http://127.0.0.1:"), "{base}");
    assert!(!home.exists(".gemini/antigravity-cli/settings.json"));

    // The wrapper (`default`) in Go mode applies the same bridge and args
    // while settings.json still says Google sign-in.
    home.write_json(".gemini/antigravity-cli/settings.json", json!({"showThinking": true}));
    home.ok(&["use", "antigravity", "go"]);
    let before = home.read(".gemini/antigravity-cli/settings.json");
    let launch = home.launch_with(&["antigravity", "default", "-p", "hi"], &env);
    let argv = args_after_bin(&launch);
    assert_eq!(argv[0], "--settings");
    assert_eq!(&argv[2..], ["--model", "deepseek-v4.1-flash", "-p", "hi"]);
    assert_eq!(launch.env.get("GEMINI_API_KEY").map(String::as_str), Some("go-key-1234"));
    assert!(launch.env.contains_key("GOOGLE_GEMINI_BASE_URL"));
    assert_eq!(home.read(".gemini/antigravity-cli/settings.json"), before);
}

#[test]
fn antigravity_lists_models_for_each_mode() {
    let home = Home::new();
    let gemini = home.ok(&["models", "antigravity", "gemini", "--catalog"]);
    contains(&gemini, "25 models");
    contains(&gemini, "Gemini 4 Neon (High)");
    let google = home.ok(&["models", "antigravity", "google", "--catalog"]);
    contains(&google, "Gemini Helium (High)");
    contains(&google, "Orchestrator (Neon)");
    let go = home.ok(&["models", "antigravity", "go", "--catalog"]);
    contains(&go, "deepseek-v4.1-flash");
    contains(&go, "kimi-k3");
    let api = home.ok(&["models", "antigravity", "api", "--catalog"]);
    contains(&api, "gemini-4-argon");
    contains(&api, "claude-sonnet-5-5");
}

// --- OpenCode API ----------------------------------------------------------

#[test]
fn claude_api_config_and_one_shot() {
    let home = Home::new();
    home.ok(&["use", "claude", "api"]);
    let settings = home.read_json(".claude/settings.json");
    assert_eq!(
        settings["env"],
        json!({
            "ANTHROPIC_BASE_URL": "https://opencode.ai/inference/anthropic",
            "ANTHROPIC_DEFAULT_OPUS_MODEL": "claude-opus-5-5",
            "ANTHROPIC_DEFAULT_SONNET_MODEL": "claude-sonnet-5-5",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL": "claude-haiku-5-5",
            "CLAUDE_CODE_SUBAGENT_MODEL": "claude-sonnet-5-5",
            "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS": "1"
        })
    );
    assert_eq!(settings["apiKeyHelper"], "plugpanel key opencode-api");
    let status = home.status("claude");
    assert_eq!(status.provider.as_deref(), Some("api"));
    assert_eq!(status.detail, "claude-sonnet-5-5");

    let launch = home.launch_with(
        &["claude", "api", "-p", "hi"],
        &[("OPENCODE_API_KEY", "api-secret"), ("ANTHROPIC_API_KEY", "inherited")],
    );
    assert_eq!(args_after_bin(&launch), ["-p", "hi"]);
    assert_eq!(launch.env["ANTHROPIC_AUTH_TOKEN"], "api-secret");
    assert_eq!(launch.env["ANTHROPIC_BASE_URL"], "https://opencode.ai/inference/anthropic");
    assert_eq!(launch.env["ANTHROPIC_DEFAULT_OPUS_MODEL"], "claude-opus-5-5");
    assert_eq!(launch.env["CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS"], "1");
    assert!(launch.unset.contains(&"ANTHROPIC_API_KEY".to_string()));
}

#[test]
fn codex_api_switch_and_one_shot() {
    let home = Home::new();
    home.write(".codex/config.toml", CODEX_CONFIG);
    let out = home.ok(&["use", "codex", "api"]);
    contains(&out, "codex: api (gpt-6.1-sol via opencode");
    let config = codex(&home);
    assert_eq!(config["model"].as_str(), Some("gpt-6.1-sol"));
    assert_eq!(config["model_provider"].as_str(), Some("opencode"));
    let table = &config["model_providers"]["opencode"];
    assert_eq!(table["name"].as_str(), Some("OpenCode API"));
    assert_eq!(table["base_url"].as_str(), Some("https://opencode.ai/inference/openai/v1"));
    assert_eq!(table["wire_api"].as_str(), Some("responses"));
    assert_eq!(table["auth"]["command"].as_str(), Some("plugpanel"));
    let auth_args: Vec<&str> =
        table["auth"]["args"].as_array().unwrap().iter().map(|value| value.as_str().unwrap()).collect();
    assert_eq!(auth_args, ["key", "opencode-api"]);
    let status = home.status("codex");
    assert_eq!(status.provider.as_deref(), Some("api"));
    assert_eq!(status.detail, "gpt-6.1-sol");

    let fresh = Home::new();
    let launch = fresh.launch_with(&["codex", "api", "exec", "hi"], &[("OPENCODE_API_KEY", "api-key-1234")]);
    let argv = args_after_bin(&launch);
    let inline = argv
        .iter()
        .find(|a| a.starts_with("model_providers.opencode="))
        .unwrap_or_else(|| panic!("missing provider table in {argv:?}"));
    contains(inline, "name = \"OpenCode API\"");
    contains(inline, "base_url = \"https://opencode.ai/inference/openai/v1\"");
    contains(inline, "wire_api = \"responses\"");
    contains(inline, "auth = { command = \"plugpanel\", args = [\"key\", \"opencode-api\"] }");
    assert!(argv.contains(&"model_provider=opencode"), "{argv:?}");
    let m = argv.iter().position(|a| *a == "-m").unwrap();
    assert_eq!(argv[m + 1], "gpt-6.1-sol");
    assert_eq!(&argv[argv.len() - 2..], ["exec", "hi"]);
}

#[test]
fn opencode_and_kilo_api_switch_and_one_shot() {
    let home = Home::new();
    home.ok(&["use", "opencode", "api"]);
    let config = home.read_json(".config/opencode/opencode.jsonc");
    assert_eq!(config["model"], "opencode/claude-sonnet-5-5");
    assert_eq!(config["small_model"], "opencode/glm-5.3-flash");
    let state = home.read_json(".local/state/opencode/model.json");
    assert_eq!(state["recent"][0], json!({"providerID": "opencode", "modelID": "claude-sonnet-5-5"}));
    assert!(state["variant"].get("opencode/claude-sonnet-5-5").is_some());
    let status = home.status("opencode");
    assert_eq!(status.provider.as_deref(), Some("api"));
    assert_eq!(status.detail, "opencode/claude-sonnet-5-5");
    home.write_json(
        ".local/share/opencode/auth.json",
        json!({"opencode": {"type": "api", "key": "api-secret"}}),
    );
    let launch = home.launch_with(&["opencode", "api", "run", "x"], &[]);
    assert_eq!(args_after_bin(&launch), ["run", "x"]);
    let inline: Value = serde_json::from_str(&launch.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
    assert_eq!(
        inline,
        json!({
            "model": "opencode/claude-sonnet-5-5",
            "small_model": "opencode/glm-5.3-flash"
        })
    );
    assert_eq!(launch.env["OPENCODE_API_KEY"], "api-secret");

    let kilo = Home::new();
    kilo.ok(&["use", "kilo", "api"]);
    let config = kilo.read_json(".config/kilo/kilo.jsonc");
    assert_eq!(config["model"], "opencode/claude-sonnet-5-5");
    assert_eq!(config["small_model"], "opencode/glm-5.3-flash");
    let state = kilo.read_json(".local/state/kilo/model.json");
    assert_eq!(state["model"]["code"], json!({"providerID": "opencode", "modelID": "claude-sonnet-5-5"}));
    let status = kilo.status("kilo");
    assert_eq!(status.provider.as_deref(), Some("api"));
    assert_eq!(status.detail, "opencode/claude-sonnet-5-5");
    kilo.write_json(
        ".local/share/opencode/auth.json",
        json!({"opencode": {"type": "api", "key": "api-secret"}}),
    );
    let launch = kilo.launch_with(&["kilo", "api", "run", "x"], &[]);
    assert_eq!(args_after_bin(&launch), ["-m", "opencode/claude-sonnet-5-5", "run", "x"]);
    assert_eq!(launch.env["OPENCODE_API_KEY"], "api-secret");
}

#[test]
fn pi_and_hermes_api_switch_and_one_shot() {
    let home = Home::new();
    home.ok(&["use", "pi", "api"]);
    assert_eq!(
        home.read_json(".pi/agent/settings.json"),
        json!({
            "defaultProvider": "opencode",
            "defaultModel": "claude-sonnet-5-5",
            "enabledModels": ["opencode/claude-sonnet-5-5"]
        })
    );
    let status = home.status("pi");
    assert_eq!(status.provider.as_deref(), Some("api"));
    assert_eq!(status.detail, "opencode/claude-sonnet-5-5");
    // The stored opencode-zen credential fallback reaches Pi as its key.
    home.write_json(
        ".local/share/opencode/auth.json",
        json!({"opencode-zen": {"type": "api", "key": "zen-secret"}}),
    );
    let launch = home.launch_with(&["pi", "api"], &[]);
    assert_eq!(
        args_after_bin(&launch),
        [
            "--provider",
            "opencode",
            "--models",
            "opencode/claude-sonnet-5-5",
            "--model",
            "claude-sonnet-5-5",
            "--api-key",
            "zen-secret"
        ]
    );
    assert_eq!(launch.env["OPENCODE_API_KEY"], "zen-secret");

    let hermes = Home::new();
    assert_eq!(hermes.ok(&["use", "hermes", "api"]).trim(), "hermes: api (opencode-zen/claude-sonnet-5-5)");
    assert_eq!(hermes.read(".hermes/fake/model.provider"), "opencode-zen");
    assert_eq!(hermes.read(".hermes/fake/model.default"), "claude-sonnet-5-5");
    let status = hermes.status("hermes");
    assert_eq!(status.provider.as_deref(), Some("api"));
    assert_eq!(status.detail, "opencode-zen/claude-sonnet-5-5");
    hermes.write_json(
        ".local/share/opencode/auth.json",
        json!({"opencode-zen": {"type": "api", "key": "zen-secret"}}),
    );
    let launch = hermes.launch_with(&["hermes", "api", "chat"], &[]);
    assert_eq!(args_after_bin(&launch), ["--provider", "opencode-zen", "-m", "claude-sonnet-5-5", "chat"]);
    assert_eq!(launch.env["OPENCODE_ZEN_API_KEY"], "zen-secret");
    assert_eq!(launch.env["OPENCODE_API_KEY"], "zen-secret");
}

#[test]
fn copilot_api_switch_and_one_shot() {
    let home = Home::new();
    let launch = home.launch_with(&["copilot", "api", "-p", "hi"], &[("OPENCODE_API_KEY", "api-secret")]);
    assert_eq!(args_after_bin(&launch), ["--model", "opencode/claude-sonnet-5-5", "-p", "hi"]);
    assert!(!home.exists(".copilot/providers.json"));
    let registry: Value =
        serde_json::from_str(&std::fs::read_to_string(&launch.env["COPILOT_PROVIDERS_CONFIG"]).unwrap())
            .unwrap();
    assert_eq!(
        registry["providers"],
        json!([{
            "name": "opencode",
            "type": "openai",
            "baseUrl": "https://opencode.ai/inference/openai/v1",
            "wireApi": "completions",
            "apiKeyCommand": "plugpanel key opencode-api"
        }])
    );
    assert_eq!(registry["models"], json!([{"id": "claude-sonnet-5-5", "provider": "opencode"}]));

    home.ok(&["use", "copilot", "api"]);
    assert_eq!(home.read_json(".copilot/settings.json")["model"], "opencode/claude-sonnet-5-5");
    let registry = home.read_json(".copilot/providers.json");
    assert_eq!(
        registry["providers"],
        json!([{
            "name": "opencode",
            "type": "openai",
            "baseUrl": "https://opencode.ai/inference/openai/v1",
            "wireApi": "completions",
            "apiKeyCommand": "plugpanel key opencode-api"
        }])
    );
    let status = home.status("copilot");
    assert_eq!(status.provider.as_deref(), Some("api"));
    assert_eq!(status.detail, "opencode/claude-sonnet-5-5");
}

#[test]
fn antigravity_api_mode_switches_and_isolates_bridge_models() {
    let home = Home::new();
    home.write_json(
        ".gemini/antigravity-cli/settings.json",
        json!({
            "showThinking": true,
            "customModelsConfig": {"customModels": {"mine": {"modelId": "mine"}}},
        }),
    );
    home.ok(&["use", "antigravity", "go"]);
    let go_settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert!(go_settings["customModelsConfig"]["customModels"].get("deepseek-v4-pro").is_some());
    assert!(go_settings["customModelsConfig"]["customModels"].get("claude-sonnet-5-5").is_none());

    let out = home.ok(&["use", "antigravity", "api"]);
    contains(&out, "antigravity: api (gemini-4-argon, ");
    let settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert_eq!(settings["modelProvider"], "gemini");
    assert_eq!(settings["model"], "gemini-4-argon");
    assert_eq!(settings["showThinking"], true);
    let custom = &settings["customModelsConfig"]["customModels"];
    assert_eq!(custom["gemini-4-argon"]["modelName"], "gemini-api://gemini-4-argon");
    assert_eq!(custom["claude-sonnet-5-5"]["modelId"], "claude-sonnet-5-5");
    assert!(custom.get("deepseek-v4-pro").is_none()); // Go-only model stripped
    assert!(custom.get("mine").is_some());
    assert_eq!(home.read(".config/plugpanel/antigravity.state"), "api\n");
    assert!(!home.exists(".gemini/antigravity/settings.json"));
    let status = home.status("antigravity");
    assert_eq!(status.provider.as_deref(), Some("api"));
    assert_eq!(status.detail, "gemini-4-argon");

    // Picking another API model applies at once.
    home.ok(&["model", "antigravity", "api", "claude-sonnet-5-5"]);
    assert_eq!(home.status("antigravity").detail, "claude-sonnet-5-5");
    assert_eq!(home.read_json(".gemini/antigravity-cli/settings.json")["model"], "claude-sonnet-5-5");

    // Back to Go: API-only entries go, Go's list returns, user models stay.
    home.ok(&["use", "antigravity", "go"]);
    let settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert_eq!(settings["modelProvider"], "gemini");
    assert_eq!(settings["model"], "deepseek-v4.1-flash");
    let custom = &settings["customModelsConfig"]["customModels"];
    assert!(custom.get("claude-sonnet-5-5").is_none());
    assert!(custom.get("gemini-4-argon").is_none());
    assert!(custom.get("deepseek-v4-pro").is_some());
    assert!(custom.get("mine").is_some());
    assert_eq!(home.read(".config/plugpanel/antigravity.state"), "go\n");

    // Leaving bridge mode strips every bridged provider's entries.
    home.ok(&["use", "antigravity", "gemini"]);
    let settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert_eq!(settings["model"], "Gemini 4 Neon (High)");
    let custom = &settings["customModelsConfig"]["customModels"];
    assert!(custom.get("deepseek-v4-pro").is_none());
    assert!(custom.get("kimi-k3").is_none());
    assert!(custom.get("mine").is_some());
    assert!(!home.exists(".config/plugpanel/antigravity.state"));
    assert_eq!(home.status("antigravity").provider.as_deref(), Some("gemini"));
}

#[test]
fn antigravity_api_legacy_settings_are_recognised() {
    let home = Home::new();
    home.write_json(
        ".gemini/antigravity-cli/settings.json",
        json!({
            "modelProvider": "gemini",
            "model": "claude-sonnet-5-5",
            "customModelsConfig": {"customModels": {
                "claude-sonnet-5-5": {
                    "modelId": "claude-sonnet-5-5",
                    "modelName": "gemini-api://claude-sonnet-5-5",
                    "label": "claude-sonnet-5-5",
                    "apiProvider": "API_PROVIDER_GOOGLE_GEMINI",
                },
                "mine": {"modelId": "mine"},
            }},
        }),
    );
    let status = home.status("antigravity");
    assert_eq!(status.provider.as_deref(), Some("api"));
    assert_eq!(status.detail, "claude-sonnet-5-5");
    home.ok(&["use", "antigravity", "google"]);
    let settings = home.read_json(".gemini/antigravity-cli/settings.json");
    assert!(settings.get("modelProvider").is_none());
    let custom = &settings["customModelsConfig"]["customModels"];
    assert!(custom.get("claude-sonnet-5-5").is_none());
    assert!(custom.get("mine").is_some());
}

#[test]
fn antigravity_api_launch_starts_the_bridge_and_passes_api_models() {
    let home = Home::new();
    let env = [("OPENCODE_API_KEY", "api-key-1234")];
    let launch = home.launch_with(&["antigravity", "api", "-p", "hi"], &env);
    let argv = args_after_bin(&launch);
    assert_eq!(argv[0], "--settings");
    let settings: Value = serde_json::from_str(argv[1]).unwrap();
    assert_eq!(settings["modelProvider"], "gemini");
    assert_eq!(
        settings["customModelsConfig"]["customModels"]["gemini-4-argon"]["modelName"],
        "gemini-api://gemini-4-argon"
    );
    assert_eq!(
        settings["customModelsConfig"]["customModels"]["claude-sonnet-5-5"]["modelId"],
        "claude-sonnet-5-5"
    );
    assert_eq!(&argv[2..], ["--model", "gemini-4-argon", "-p", "hi"]);
    assert_eq!(launch.env.get("GEMINI_API_KEY").map(String::as_str), Some("api-key-1234"));
    let base = launch.env.get("GOOGLE_GEMINI_BASE_URL").expect("bridge URL");
    assert!(base.starts_with("http://127.0.0.1:"), "{base}");
    assert!(!home.exists(".gemini/antigravity-cli/settings.json"));
}

// --- shared behaviour ------------------------------------------------------

#[test]
fn writes_go_through_symlinks() {
    let home = Home::new();
    let real = home.write("dotfiles/settings.json", "{}");
    let link = home.path(".claude/settings.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    home.ok(&["use", "claude", "openrouter"]);
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    contains(&std::fs::read_to_string(&real).unwrap(), "openrouter.ai");
}

#[test]
fn writes_keep_file_permissions() {
    let home = Home::new();
    let path = home.write_json(".pi/agent/settings.json", json!({}));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    home.ok(&["use", "pi", "go"]);
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn unconfigured_harnesses_say_so() {
    let home = Home::new();
    for tool in ["pi", "kilo", "hermes", "copilot", "opencode"] {
        let status = home.status(tool);
        assert_eq!(status.provider, None, "{tool}");
        assert_eq!(status.detail, "not configured", "{tool}");
    }
}

#[test]
fn invalid_json_config_is_an_error() {
    let home = Home::new();
    home.write(".pi/agent/settings.json", "{oops");
    contains(&home.fails(&["use", "pi", "go"]), "invalid JSON");
}
