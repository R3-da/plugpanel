# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
uses [Semantic Versioning](https://semver.org/).

All 0.x releases are **alpha**: commands, the catalog format and the files
plugpanel writes may change between minor versions.

## [Unreleased]

### Added

- **Gemini API across OpenAI-compatible harnesses** (`codex`, `opencode`, `kilo`,
  `pi`, `hermes`, `copilot`) with `models_url`, bearer auth, and `gemini` shim
  names, alongside existing Antigravity support.
- **Reasoning effort overrides** (`low`, `medium`, `high`, `xhigh`) via
  `plugpanel effort <tool> <provider> [level|--reset]`, `POST /api/effort`,
  the routing page detail table, and the desktop tray menu. Applied to
  Claude Code (`CLAUDE_CODE_EFFORT_LEVEL`), Codex (`model_reasoning_effort` in
  `config.toml` and launch args), and Pi (`defaultThinkingLevel`).
- **Add/remove/restore providers and harnesses in the routing page**
  (`POST /api/provider/add`, `/api/provider/remove`, `/api/provider/restore`,
  `/api/tool/add`, `/api/tool/remove`), with **+ Add** modals and remove
  controls, plus one-click restore for removed built-in providers.
- **Richer desktop tray menu** (`plugpanel-desktop`): per-harness **Model** and
  **Effort** submenus, **Copy launch command**, and **Refresh status**;
  `--print-menu` also prints active model and effort.

- **OpenCode API as a provider (`api`)** — the pay-as-you-go OpenCode Console
  API, alongside OpenCode Go, across all eight harnesses. One credential
  (`opencode-api`, read from `OPENCODE_API_KEY`, `OPENCODE_ZEN_API_KEY` or
  OpenCode's stored `opencode` / `opencode-zen` login) and one public
  `/models` list (`models_auth = "none"`). Aliases: `opencode-api`, `zen`,
  `console`, `opencode-console`; one-shots: `claude-api`, `codex-api`,
  `opencode-api`, `antigravity-api`, and so on.
  - Claude Code uses the Anthropic-compatible endpoint
    (`https://opencode.ai/inference/anthropic`) with Opus, Sonnet and Haiku
    model tiers.
  - Codex gets `model_provider = "opencode"` and an `opencode` table
    (`OpenCode API`, `https://opencode.ai/inference/openai/v1`, Responses
    API) in `config.toml`.
  - OpenCode and Kilo use `opencode/<slug>` model ids and
    `OPENCODE_API_KEY`.
  - Pi uses provider `opencode` with `claude-sonnet-5-5`; Hermes uses
    provider `opencode-zen`; GitHub Copilot CLI adds an `opencode`
    OpenAI-compatible provider entry (`.../inference/openai/v1`).
  - Antigravity uses bridge mode (below).
  OpenCode Go's commands, `opencode` alias, credential and existing
  Antigravity Go bridge are unchanged.
- **Provider model lists can be filtered by `type`.** OpenCode's `/models`
  endpoint returns every modality in one list; plugpanel now drops
  non-chat entries (`decision`, `embedding`, `image`, `video`,
  `transcription`, `speech`, `realtime`, plus `audio` and `moderation`)
  while keeping `chat`, `model` and untagged entries, alongside the
  existing id and output-modality filters.
- **Generalized Antigravity bridge** (`antigravity api`, `aguse api`,
  `antigravity-api`). `plugpanel bridge` takes `--provider NAME` (default
  `go`; aliases resolve through the catalog) and takes that provider's
  `bridge_url` and catalog credential unless `--target` or `--credential`
  are given. A provider's `bridge_auth = "bearer"` sends an
  `Authorization: Bearer` token upstream (OpenCode API) instead of
  `x-goog-api-key` (Go); the bridge still adds `x-opencode-session`,
  normalizes function-response turns and answers `GET .../models` with the
  active provider's catalog models. `antigravity api` records `api` in
  `antigravity.state` and its own `customModelsConfig` entries, and the `agy`
  ACP proxy advertises and maps the active bridged provider's models.
  Switching among Go, API, Google and Gemini swaps or strips bridged model
  entries while keeping your own custom models; old Go-only settings are
  still recognized.

### Changed

- **Claude Code support is CLI-only.** Documented that plugpanel configures
  Claude Code's `~/.claude/settings.json` (the `claude` CLI and clients that
  read it), and that the Claude desktop app is not supported for routing or
  OpenCode Go: its model picker shows Anthropic's own account/plan models.
  OpenCode Go serves only `claude-haiku-5-5` among Claude models.

- **New Plugpanel logo and icon set.** The routing page favicon and header
  mark, README logo, desktop app icons (PNG, ICNS, ICO), menu-bar tray glyph
  and documentation media now use the new P-shaped plug mark and brand
  colors.

## [0.4.0] - 2026-12-14

### Added

- **Antigravity on OpenCode Go** (`antigravity go`, `aguse go`):
  **Antigravity support is CLI-only** — the `antigravity` / `agy` CLI wrapper
  and ACP clients that launch it (Orca's Antigravity chat); the Antigravity
  panel in the Gemini desktop app is not supported. Go serves its
  text models on a Gemini-compatible endpoint; a loopback bridge in plugpanel
  adds the `x-opencode-session` header Go requires, normalises function
  responses to a `user` turn, and forwards streaming answers. `antigravity go`
  writes api-key mode (`modelProvider: "gemini"`) and Go's `customModelsConfig`
  into `settings.json` and records the mode in
  `~/.config/plugpanel/antigravity.state`; the wrapper and `antigravity-go`
  start a bridge per launch. `plugpanel bridge` runs a persistent bridge on
  `127.0.0.1:48721` for clients that call `agy` directly (Orca's Antigravity
  chat, the IDE): it resolves the `opencode-go` credential itself and only
  needs `GOOGLE_GEMINI_BASE_URL` and a placeholder `GEMINI_API_KEY` from the
  client. The bridge maps built-in Gemini model ids to Antigravity's
  configured Go model; catalog Go model ids pass through. In Go mode the `agy`
  shim also proxies ACP: Orca's Antigravity chat picker shows the catalog's
  Go model names instead of agy's built-in Gemini models, and picking a Go
  model selects a carrier model in agy that the bridge maps back to the
  picked Go model. It also offers Orca's "Approve for me" (`auto`) permission
  mode, which agy hides in Gemini API-key mode, and auto-approves agy's
  remaining permission requests when selected. Go mode writes its settings to
  `~/.gemini/antigravity-cli/settings.json` (including the selected model),
  and switching to Google or Gemini cleans it. **The Antigravity panel in the
  Gemini desktop app is not supported for OpenCode Go** (it does not honor a
  custom Gemini base URL in API-key mode and would spin on "Loading
  models..."); stale `~/.gemini/antigravity/settings.json` is removed so the
  panel stays on the Google account. The bridge answers Gemini
  `GET .../models` discovery with the catalog's Go models. `--wrap` now also
  wraps `agy`.
- **Model lists now come from the provider.** `plugpanel models` asks each
  provider's `/models` endpoint (OpenCode Go with its key, OpenRouter
  publicly), filters out embeddings, `:batch` and image/audio endpoints, and
  caches the answer for an hour; `--refresh` asks again, `--catalog` stays
  offline, and `--json` reports whether the list is live, cached or the
  catalog fallback. The routing page's per-link pickers fill from
  `/api/models` and can re-ask the provider, so they show what the provider
  actually serves rather than the catalog's curated list. Providers without
  an endpoint (subscription logins) keep the catalog list with the reason
  shown.
- The routing page's model picker is a searchable combobox instead of a long
  `<select>`: typing ranks exact ids, id/name prefixes and word starts first;
  every word must match, so `kimi free` narrows. It shows the model name with
  the id beside it, keeps the last five picks per link under "Recent", marks
  the current model, and refreshes just that link from the provider.

- **Per-link model picker.** `plugpanel models [tool] [provider]` lists the
  models each harness can be pointed at on each provider, rendered in that
  harness's own spelling; `plugpanel model <tool> <provider> <model>` (or
  `use ... --model`) picks one. Picks live in `~/.config/plugpanel/models.toml`
  and are merged after the catalog, so the user's catalog is never rewritten;
  a pick on the link a harness uses now is applied immediately. The routing
  page has the same picker in each row of its per-link table. Provider lists
  are canonical (`[providers.<name>.models]`), and each harness renders them
  through `model_id` (for example `opencode-go/{slug}`) so one list serves
  every harness.

### Changed

- Adds `ureq` (rustls 0.23, no runtime dependency) for the provider
  `/models` requests. Model lists are cached under `~/.cache/plugpanel/models/`.
- **Renamed: harness-bridge is now plugpanel.** The binary is `plugpanel`,
  the crates are `plugpanel` and `plugpanel-desktop`, the Nix packages are
  `packages.plugpanel` / `packages.plugpanel-desktop`, the home-manager
  module is `programs.plugpanel`, and config lives in
  `~/.config/plugpanel`. Existing setups keep working:
  - `~/.config/hbridge` is moved to `~/.config/plugpanel` on first run, so
    the catalog and saved keys carry over.
  - `HBRIDGE_CATALOG`, `HBRIDGE_KEYSTORE` and `HBRIDGE_TEST_PATH` are still
    read when the `PLUGPANEL_*` name is unset.
  - Shims written by earlier versions are still recognised, so
    `plugpanel install-shims` replaces them and `plugpanel uninstall-shims`
    removes them.
  - Codex model catalogs named `hbridge-models-*.json` are still recognised
    and replaced.
  - Run `plugpanel use <tool> <provider>` once per harness to rewrite a
    stored `hbridge` command in Codex's auth table or Claude Code's
    `apiKeyHelper`; `[settings] self = "hbridge"` is treated as `"plugpanel"`.
- Dependency updates are taken by hand, one at a time: Dependabot is gone and
  CI runs `cargo audit` on `rust/Cargo.lock` instead. The release workflow
  bundles its downloads with `actions/upload-artifact@v7` and unpacks them
  with `actions/download-artifact@v8`, which fails on a digest mismatch.
- `serde_json` 1.0.154 → 1.0.157, moving past three RustSec advisories
  (RUSTSEC-2026-0649, -0650 and -0659). No other dependency moved.

Releases before this one shipped as harness-bridge (`hbridge`); their entries
below use that name.

## [0.3.0] - 2026-11-30

### Added

- **Windows (experimental):** the CLI and desktop app build for Windows, with
  `.cmd` shims, and releases include a `.zip`, an `.msi` and an NSIS
  installer. Untested on a real Windows machine so far.
- Releases include prebuilt CLI binaries and desktop app packages for macOS
  (universal) and Linux (x86_64, arm64), with `SHA256SUMS`.

### Changed

- The behaviour spec is now Rust integration tests (`rust/hbridge/tests`), so
  `cargo test` runs everything and the project needs no Python outside the
  README media script.

## [0.2.0] - 2026-11-29

### Added

- **Harness Bridge desktop app** (`packages.harness-bridge-desktop`,
  `programs.hbridge.desktop.enable`): a menu bar switch with one sub-menu per
  harness, the routing page in a native window served from inside the app,
  and a restart item when Nix installs a newer build. Menu bar only on macOS.
- **OpenCode** as a harness (`ocuse`, `opencode-go`, `opencode-or`). Its
  subscription is OpenCode Go. Switches write `model` / `small_model`, reload
  every folder a running OpenCode 2.x server has loaded, and one-shots pass
  the model as inline config with `--standalone`.
- Stored OpenCode keys and logins are also read from 2.x's `account.json`.
- The routing page warns when it runs an older build than the installed one.
- `spec/`: an implementation-independent behaviour spec (92 cases) that every
  build runs.

### Changed

- **Rewritten in Rust**: one native binary with no runtime dependencies.
  Same commands, catalog, shims and routing page; wrapped launches start
  about twice as fast. The Python implementation is the `v0.1.0` tag.
- Provider cards in the routing page grow with their outlet instead of
  overflowing it, and the snackbar shows above the cards.

### Fixed

- `hbridge ... | head` exits quietly instead of failing on a closed pipe.

## [0.1.0] - 2026-11-28

### Added

- First release (Python): `hbridge use` / `run` / `status` / `key` / `login`
  for Claude Code, Codex, Kilo, Pi, Hermes and GitHub Copilot CLI across their
  subscriptions, OpenCode Go and OpenRouter; shims (`ccuse`, `codex-go`, ...);
  the `hbridge ui` routing page; Nix package and home-manager module.

[Unreleased]: https://github.com/R3-da/plugpanel/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/R3-da/plugpanel/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/R3-da/plugpanel/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/R3-da/plugpanel/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/R3-da/plugpanel/releases/tag/v0.1.0
