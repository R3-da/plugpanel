<p align="center">
  <img src="docs/assets/logo.svg" width="96" alt="plugpanel logo">
</p>

<h1 align="center">plugpanel</h1>

<p align="center">
  <a href="https://github.com/R3-da/plugpanel/actions/workflows/ci.yml"><img src="https://github.com/R3-da/plugpanel/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux%20%7C%20Windows%20(experimental)-lightgrey.svg" alt="macOS, Linux, and Windows (experimental)">
  <a href="https://github.com/R3-da/plugpanel/releases"><img src="https://img.shields.io/badge/status-alpha-orange.svg" alt="Status: alpha"></a>
</p>

<p align="center">
  One catalog and one command, <code>plugpanel</code>, to plug your coding-agent
  harnesses into the provider you want: their own subscription, an
  <strong>OpenCode Go</strong> subscription, an <strong>OpenCode API</strong>
  key (pay as you go), or <strong>OpenRouter</strong>.
</p>

> [!WARNING]
> **Alpha.** plugpanel works day to day, but commands, the catalog format
> and the files it writes can still change between releases, and harnesses
> change their own config formats often. Check `plugpanel status` after
> upgrading a harness, and expect rough edges.

<p align="center">
  <img src="docs/assets/demo.gif" width="880" alt="plugpanel routing page: dragging Codex onto OpenCode Go, then switching Claude Code to OpenRouter">
</p>

<p align="center">
  <a href="https://github.com/R3-da/plugpanel/releases"><strong>Download for macOS / Linux</strong></a>
  &nbsp;·&nbsp; or <code>cargo install --git https://github.com/R3-da/plugpanel plugpanel</code>
</p>

```console
$ plugpanel status
claude    anthropic    default models
codex     go           deepseek-v4.1-flash
opencode  go           opencode-go/deepseek-v4.1-flash
kilo      go           opencode-go/deepseek-v4.1-flash
pi        openai       openai-codex/gpt-5.4
hermes    openrouter   openrouter/deepseek/deepseek-v4.1-flash

$ cxuse go            # Codex on OpenCode Go from now on (desktop app included)
$ ccuse sub           # Claude Code back on the Claude subscription
$ kilo-or             # one Kilo session on OpenRouter; config untouched
```

Supported harnesses: **Claude Code** (CLI only — the Claude desktop app is not
supported), **Codex** (CLI, TUI and the ChatGPT desktop app), **OpenCode**,
**Kilo**, **Pi**, **Hermes**, **GitHub Copilot CLI** and **Antigravity**
(`antigravity` / `agy`, CLI only — the Antigravity panel in the Gemini desktop
app is not supported). One small native binary (Rust), no runtime
dependencies.

## Why

An OpenCode Go subscription or pay-as-you-go OpenCode API key works with
many harnesses, but each one wants its provider configured differently: an
`env` block in Claude Code's `settings.json`, `model_provider` plus a
`[model_providers.*]` table in Codex's `config.toml`, a model plus a separate
state file in Kilo, and so on.
Each also has its own traps (see [Harness notes](#harness-notes)).
plugpanel handles all of that from one catalog — it is the patch panel for
your coding agents: each harness is a cable, each provider a socket, and a
switch moves the plug and leaves it there.

## FAQ

**Is plugpanel a proxy or a gateway?** No. It does not sit in your model
traffic: a switch writes the provider settings each harness expects, and a
one-shot adds flags or environment variables for that process. Everything
talks to the provider directly. (The one loopback piece is the optional
bridge for Antigravity on OpenCode Go or OpenCode API.)

**Will it overwrite my settings?** It edits only the provider keys listed
under [Harness notes](#harness-notes); unrelated settings are left alone.
Writes are atomic, keep file permissions and follow symlinks. Switching a
harness back to `sub` puts it back on its own subscription; each harness
note above describes what it adds and what is removed. There is no general
backup history: keep configs in git or copy a file before switching. For
commented OpenCode and Kilo JSONC files, plugpanel keeps the original as
`.bak` before rewriting without comments.

**Where are keys stored?** Keys saved with `plugpanel key set` or the
routing page go to the macOS Keychain or Linux Secret Service, falling back
to a `0600` file under `~/.config/plugpanel/keys/` when neither exists.
Otherwise plugpanel reads the sources you list and never writes keys into
harness config files; where a tool cannot take an environment variable, its
config gets a command that calls `plugpanel key <credential>` at request
time. See [Credentials](#credentials).

**Which apps are supported?** Codex works in the CLI, TUI and ChatGPT
desktop app. Claude Code is CLI-only (the Claude desktop app is not
supported), and Antigravity is CLI-only (the Antigravity panel in the Gemini
desktop app is not supported). See [Harness notes](#harness-notes).

**Is it stable?** It is alpha. Commands, catalog format and written files
can change, and harnesses change their config formats often. Run
`plugpanel doctor` and `plugpanel status` after upgrades.

## Install

**Download** from [Releases](https://github.com/R3-da/plugpanel/releases)
(macOS and Linux on x86_64 and arm64; Windows on x86_64, experimental):

- **CLI:** `plugpanel-<version>-<platform>.tar.gz` (`.zip` on Windows) holds
  one binary; put `plugpanel` on your `PATH`.
- **Desktop app:** `.dmg` (macOS), `.deb`, `.rpm` or `.AppImage` (Linux),
  `.msi` or `-setup.exe` (Windows).
  The macOS app isn't notarized yet: after copying it to Applications, run
  `xattr -dr com.apple.quarantine "/Applications/Plugpanel.app"` once.

> [!NOTE]
> **Windows support is experimental.** It builds and passes its unit tests in
> CI, but hasn't been used on a real Windows machine yet. Shims are `.cmd`
> files, keys are saved in a file under your profile (no Credential Manager
> yet), and the desktop app shows no notifications. Please report what you
> find. WSL works like Linux.

**Or build** with Cargo:

```sh
cargo install --git https://github.com/R3-da/plugpanel plugpanel
plugpanel install-shims        # optional: ccuse, cxuse, claude-go, codex-or, ...
plugpanel doctor               # check binaries, configs and keys
```

Nix users: see [Nix and home-manager](#nix-and-home-manager).

> [!NOTE]
> **Renamed.** This was harness-bridge (`hbridge`) before 0.4.0. An existing
> `~/.config/hbridge`, including saved keys, moves to `~/.config/plugpanel` on
> the first run; `HBRIDGE_CATALOG`, `HBRIDGE_KEYSTORE` and shims written by
> the old binary are still recognised. Run `plugpanel use <tool> <provider>`
> once per harness so the `hbridge` command stored in Codex's auth table or
> Claude Code's `apiKeyHelper` is rewritten as `plugpanel`.

## Two kinds of switch

| | Command | Writes config? | Reaches |
| --- | --- | --- | --- |
| **Permanent** | `plugpanel use <tool> <provider>` (or `ccuse go`, …) | yes | every surface that reads the tool's config: shells, IDE extensions, desktop apps |
| **One-shot** | `plugpanel run <tool> <provider> -- args` (or `codex-go`, …) | never | only the process it starts |

A permanent switch is the only way to reach surfaces that bypass your shell.
The ChatGPT desktop app, for example, runs its own bundled Codex that reads
`~/.codex/config.toml` directly. A one-shot never changes your default.

## Commands

```text
plugpanel status [tool...]          current provider and model of each harness
plugpanel use <tool> [provider]     permanent switch (no provider: show status)
plugpanel run <tool> [provider] [-- args]
                                   launch; with a provider, only for this run
plugpanel providers [tool...]       what each harness can use
plugpanel models [tool] [provider]  the models each link can pick, per harness
plugpanel model <tool> <provider> [model]
                                    show or pick the model for one link
plugpanel key <credential>          print a key (used by config-file helpers)
plugpanel key set|remove <credential>
                                   save (hidden prompt or stdin) or remove a key
plugpanel key list                  where each key comes from (never the value)
plugpanel login <tool>              run the harness's own subscription login
plugpanel bridge [--port N] [--provider NAME] [--target URL] [--credential NAME]
                                    loopback Gemini bridge for Antigravity
plugpanel doctor                    check binaries, configs and credentials
plugpanel ui [--port N] [--no-open]  the routing page in a browser
plugpanel catalog [--path]          the merged catalog as JSON
plugpanel init                      write a starter ~/.config/plugpanel/catalog.toml
plugpanel install-shims [--dir D] [--wrap] [tool...]
plugpanel uninstall-shims [--dir D]
```

Tools: `claude` (`cc`), `codex` (`cx`), `opencode` (`oc`), `kilo` (`k`), `pi`, `hermes` (`h`),
`copilot` (`cp`), `antigravity` (`agy`).
Providers: `anthropic`, `openai`, `github` (`copilot`), `go` (`opencode-go`),
`api` (`opencode-api`, `zen`, `console`, `opencode-console`), `openrouter`
(`or`), `google` (`google-account`), `gemini` (`gemini-api`).
`sub` / `subscription` always means the tool's own subscription.

OpenCode API is the pay-as-you-go Console API: one key (`opencode-api`) and
one model list across every harness. Its one-shots are `claude-api`,
`codex-api`, `opencode-api`, `antigravity-api` and so on; its aliases
`opencode-api`, `zen`, `console` and `opencode-console` all select it.

### Models per link

A harness's model can differ per provider, and each harness spells the same
provider model its own way (`deepseek-v4.1-flash` in Codex,
`opencode-go/deepseek-v4.1-flash` in OpenCode). Picking is therefore per
link, and plugpanel renders the string that harness expects:

```console
$ plugpanel models codex go
codex
  go         deepseek-v4.1-flash  (current)
             deepseek-v4.1-flash, deepseek-v4-pro, kimi-k3, glm-5.3, minimax-m3, qwen3.8-max

$ plugpanel model codex go kimi-k3     # Codex on OpenCode Go, on Kimi K3
codex: go: model kimi-k3 (applied)
```

![Codex on OpenCode Go, with the model picker open and "kimi" typed](docs/assets/model-picker.png)

Picks are written to `~/.config/plugpanel/models.toml`, never to your
hand-written catalog, and merged after it. `plugpanel model <tool>
<provider> --reset` returns to the catalog default, and `use <tool>
<provider> --model <model>` does the pick and the switch in one step. When
the pick changes the link a harness is using now, its config is rewritten
immediately; picks on other links wait for the next switch. The routing
page has the same picker in each row of the per-link table.

The lists come from the provider itself: `models` asks its `/models`
endpoint (`[providers.<name>].models_url`, with `models_auth = "bearer"` and
the provider's credential, or `"none"` for a public list) and caches the
answer for an hour. `--refresh` asks again, `--catalog` never asks, and
`--json` reports the source. If a provider cannot answer (no key, offline,
no endpoint such as a ChatGPT/Claude subscription login), the catalog list is
used and the reason is shown. The same happens in the routing page, whose
picker is a searchable combobox: type to narrow by name or id (every word must
match, best matches first), recent picks per link come first, and `↻` asks the
provider again.

Provider answers are filtered to chat models: embeddings, `:batch` variants
and image/audio/video generators are left out of the picker, and providers
that tag each entry's modality (such as OpenCode, whose `/models` list includes
image, video, transcription, speech, realtime and decision entries) are
filtered by their `type`. Provider lists can be added or narrowed in
`[providers.<name>.models]`, written once in the provider's own naming; each
harness renders them through `model_id` (for example `opencode-go/{slug}`).

### Shims

`plugpanel install-shims` writes short commands into `~/.local/bin`:

| Shim | Runs |
| --- | --- |
| `ccuse`, `cxuse`, `ocuse`, `kuse`, `piuse`, `huse`, `cpuse`, `aguse` | `plugpanel use <tool> "$@"` |
| `<tool>-<provider>`, e.g. `claude-go`, `codex-or`, `kilo-openai` | `plugpanel run <tool> <provider> -- "$@"` |
| with `--wrap`: `claude`, `codex`, … | `plugpanel run <tool> default -- "$@"` |

The `--wrap` shims put the configured provider's key into plain launches.
That matters for Claude Code on OpenCode Go when you don't rely on
`apiKeyHelper`. When plugpanel looks up the real binary, it skips its own
shims, so shadowing `claude` on `PATH` is safe. `uninstall-shims` only
removes files that plugpanel wrote.

## Routing UI (optional)

```sh
plugpanel ui            # opens the routing page in your browser
```

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshot-dark.png">
  <img src="docs/assets/screenshot-light.png" alt="plugpanel routing UI: seven harnesses, including OpenCode, on the left, each plugged into a provider on the right; Kilo is grayed out as not installed">
</picture>

Your harnesses are listed on the left and providers on the right, with a
line for each current route. Drag a harness onto a provider, or click one
and then the other, to switch it. Each link is the same permanent switch as
`plugpanel use`: it rewrites that harness's own config. Harnesses that aren't
installed are grayed out. While you drag, providers the harness can't use
are dimmed. A provider with no key available shows a warning. Selecting a
harness lists the matching `ccuse` / `codex-go` style commands. The page
refreshes every few seconds, so switches made from the terminal show up too.
Keyboard: Tab to a harness, Enter, Tab to a provider, Enter; Esc cancels.

Provider cards also manage access. A key provider has **Add key** (or
**Replace** / **Remove**): paste the key into a masked field and it is saved
in plugpanel's key store, never shown again. A subscription card lists each
harness that signs in to it, whether it is logged in, and a **Log in** button
that starts the harness's own login (`claude auth login`, `codex login`,
`copilot login`) so you finish it in your browser. If a login needs a
terminal, the page says so and names the command to run.

The page is served by plugpanel itself on `127.0.0.1` only. It needs no
extra installs. Every request must carry the random token in the
URL that `plugpanel ui` prints, and requests whose `Host` is not the loopback
address are refused. Keys never reach the page; it only learns whether one
was found and from which source. Use `--no-open` to print the URL without
opening a browser, and `--port` to pick a fixed port.

## The catalog

Built-in defaults ship with plugpanel: providers, credentials, and a model
per harness and provider. Your file at `~/.config/plugpanel/catalog.toml` (or
`$PLUGPANEL_CATALOG`) is deep-merged on top, so it only needs what you change:

```toml
# A different model for Codex on OpenCode Go.
[tools.codex.providers.go]
model = "glm-5.3"

# Claude Code on Go: Sonnet-tier work on a bigger model.
[tools.claude.providers.go.env]
ANTHROPIC_DEFAULT_SONNET_MODEL = "kimi-k3"
```

Run `plugpanel catalog` to see the merged result, and
[`default_catalog.toml`](rust/plugpanel/assets/default_catalog.toml) for every key,
with comments.

### Credentials

A key saved with `plugpanel key set` (or **Add key** on the routing page) wins
over everything else. It goes to the macOS Keychain or the Linux Secret
Service (service `plugpanel`), or to a `0600` file under
`~/.config/plugpanel/keys/` when neither exists or `PLUGPANEL_KEYSTORE=file` is
set. Remove it and the catalog sources apply again.

Otherwise keys are read from the sources you list, first match wins. They
are never written into a config file:

```toml
[credentials.opencode-go]
sources = [
  { env = "OPENCODE_GO_API_KEY" },
  { file = "~/.secrets/opencode-go" },
  { command = ["op", "read", "op://Private/OpenCode Go/credential"] },
  { opencode_auth = "opencode-go" },   # what `opencode auth login` stores
]
```

Built in, `opencode-api` reads `OPENCODE_API_KEY`, then
`OPENCODE_ZEN_API_KEY`, then an `opencode` or `opencode-zen` credential saved
by `opencode auth login`. Its `/models` list is public (`models_auth =
"none"`), so the model picker works before a key is set.

Some surfaces can't receive environment variables, such as Codex in the
desktop app or Claude Code in VS Code. For those, the permanent switch writes
a command that calls `plugpanel key <credential>` at request time: Codex's
`[model_providers.<id>.auth]` and Claude Code's `apiKeyHelper`. By default
it stores the absolute path of the plugpanel binary that ran the switch. If
you sync those config files across machines, set `[settings] self = "plugpanel"`
so they store the bare command name instead.

## Harness notes

What each permanent switch edits, and the traps it handles:

> [!IMPORTANT]
> **Claude Code support is CLI-only.** plugpanel configures Claude Code's
> `settings.json` (`~/.claude/settings.json`), which the `claude` CLI and
> clients that read that file use. **The Claude desktop app is not supported**
> for routing, OpenCode Go or OpenCode API: its model picker is Anthropic's own
> account/plan list (Fable, Opus, Sonnet, Haiku with Upgrade badges) and is not
> driven by plugpanel's catalog. Of the Claude models in that picker, OpenCode
> Go serves only `claude-haiku-5-5`; OpenCode API serves Sonnet, Opus and
> Haiku.

- **Claude Code**. Edits `settings.json` (`$CLAUDE_CONFIG_DIR`, default
  `~/.claude`): sets the `env` block (base URL and model tiers) and
  `apiKeyHelper`, so the VS Code extension and other bundled binaries get the
  key too. Your other `env` keys and `model` are left alone. Switching back to
  `anthropic` removes them, and only removes an `apiKeyHelper` that plugpanel
  wrote. Launches clear stray `ANTHROPIC_*` variables, which would otherwise
  override the configuration. Non-Claude models get
  `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS=1`.
- **Codex**. Edits `config.toml` (`$CODEX_HOME`, default `~/.codex`): sets
  the top-level `model` and `model_provider` with line edits, so comments and
  layout survive, and adds the `[model_providers.<id>]` table if it is
  missing. A table you already have is never touched. Launches unset
  `OPENAI_API_KEY`, `OPENAI_BASE_URL` and `CODEX_API_KEY`, because an inherited
  key beats the ChatGPT login and would silently take you off the
  subscription. One-shots pass `-c`/`-m` before any subcommand; Codex
  requires that order. The desktop app sometimes writes a second top-level
  `model` pair; plugpanel removes it.
  A provider's `models` list (slugs, or `{ slug, name }`) is written to
  `plugpanel-models-<provider>.json` next to `config.toml`, and
  `model_catalog_json` points at it. Without it the ChatGPT desktop app's
  model picker only offers OpenAI's models, which another provider rejects.
  Each entry copies the shape of a model from `codex debug models --bundled`,
  so it keeps working across Codex releases. Switching to a provider without
  `models` removes the line; a `model_catalog_json` of your own is kept.
- **OpenCode**. Edits `opencode.jsonc` (or `opencode.json`) under
  `$XDG_CONFIG_HOME/opencode` (`model`, `small_model`), which OpenCode prefers
  over its recently used models, and moves the model to the top of that list
  in `$XDG_STATE_HOME/opencode/model.json`. Comments are handled as for Kilo.
  OpenCode 2.x reads these legacy keys and converts them itself. OpenCode
  API selects provider `opencode` (`opencode/claude-sonnet-5-5`), which is
  OpenCode's own Zen provider id, with the key in `OPENCODE_API_KEY`. Its
  background service loads config once per project folder and keeps it, so
  a switch also reloads every folder a running service has loaded (an
  editor or Orca workspace would otherwise keep the old model); it never
  starts a service. One-shots
  pass the model as inline config (`OPENCODE_CONFIG_CONTENT`), since 2.x has
  no top-level `--model`, and add `--standalone` when the binary has it: a
  2.x session otherwise attaches to the shared background service, which
  never sees the one-shot's key or model. OpenCode's subscription is
  OpenCode Go, so `ocuse sub` means `ocuse go`. Keys stored by
  `opencode auth login` are read from `auth.json` (1.x) or `account.json`
  (2.x).
- **Kilo**. Edits `kilo.jsonc` (or `kilo.json`) under `$XDG_CONFIG_HOME/kilo`
  (`model`, `small_model`) and the active model in
  `$XDG_STATE_HOME/kilo/model.json`, which Kilo prefers over the config.
  OpenCode API uses the same `opencode/<slug>` spelling as OpenCode. A file
  with comments is backed up to `kilo.jsonc.bak` before being rewritten as
  plain JSON.
- **Pi**. Edits `~/.pi/agent/settings.json` (`$PI_CODING_AGENT_DIR`):
  `defaultProvider`, `defaultModel` and an exact `enabledModels` scope.
  One-shots pass `--provider --models --model`, plus `--api-key`, which
  beats a stale entry in Pi's `auth.json`. OpenCode API uses provider
  `opencode` with `OPENCODE_API_KEY`.
- **Hermes**. Calls `hermes config set model.provider/model.default`, so
  plugins and unrelated settings are preserved. OpenCode Go requires Hermes
  0.21.5 or newer, the first release that sends the `x-opencode-session`
  header. OpenCode API uses Hermes's `opencode-zen` provider with
  `claude-sonnet-5-5` and `OPENCODE_ZEN_API_KEY`.
> [!IMPORTANT]
> **Antigravity support is CLI-only.** plugpanel configures the Antigravity
> CLI (`antigravity` / `agy`, including ACP clients such as Orca's Antigravity
> chat that launch it). **The Antigravity panel inside the Gemini desktop app
> is not supported for routing, OpenCode Go or OpenCode API** — it does not
> honor a custom Gemini base URL and stays on its signed-in Google account.

- **Antigravity**. Edits `settings.json` (`~/.gemini/antigravity-cli`):
  `modelProvider` is `"gemini"` for the Gemini API and the Go/API bridges
  (key in `GEMINI_API_KEY`) and removed for the signed-in Google account.
  `model` is written as the label `antigravity models` prints; identifiers do
  not resolve in the file. One-shots pass `--settings '{"modelProvider":...}'` and
  `--model` instead of editing it, with the key in the environment, so a
  one-shot `google` overrides an API-key file and vice versa. Other settings
  keys are left alone, `plugpanel login antigravity` runs `antigravity login`
  (status: `antigravity login --status`), and `plugpanel models antigravity
  gemini` lists the 25 API-key models with their effort levels while
  `... google` adds Gemini Helium and the Orchestrator rows.
- **Antigravity on OpenCode Go and OpenCode API** (`antigravity go`,
  `antigravity api`, `aguse go`, `aguse api`, `antigravity-go`,
  `antigravity-api`). Both serve text models on Gemini-compatible endpoints —
  Go at `https://opencode.ai/inference/go/google` with `x-goog-api-key`, API
  at `https://opencode.ai/inference/google` with an `Authorization: Bearer`
  token — which Antigravity can use through a loopback bridge. The bridge adds
  the `x-opencode-session` header both endpoints require, moves function
  responses onto a `user` turn (the translator rejects them on a `model`
  turn), and streams answers back untouched. `antigravity go` / `antigravity
  api` write `modelProvider: "gemini"`, the selected model, and that
  provider's models as `customModelsConfig` entries into
  `~/.gemini/antigravity-cli/settings.json` for the CLI (keeping your own
  entries), and record the mode in
  `~/.config/plugpanel/antigravity.state`. Switching between Go and API swaps
  the bridged entries; switching to Google or Gemini strips them from the CLI
  file. The `antigravity` wrapper and `antigravity-go` / `antigravity-api`
  start a bridge for their own launch, so they need no daemon. For clients
  that run `agy` directly and honor `GOOGLE_GEMINI_BASE_URL` — **Orca's
  Antigravity chat**, other ACP clients — run the persistent bridge:

  ```sh
  plugpanel bridge                 # 127.0.0.1:48721 -> OpenCode Go's Gemini endpoint
  plugpanel bridge --provider api  # ... or OpenCode API's endpoint
  export GOOGLE_GEMINI_BASE_URL=http://127.0.0.1:48721
  export GEMINI_API_KEY=plugpanel-bridge   # placeholder; the bridge resolves
                                           # the catalog key itself
  ```

  With those two variables (and Orca set to its Gemini API-key auth method)
  the bridge modes work there too. `--provider` picks `go` (the default) or
  `api` (and its aliases); the bridge takes that provider's `bridge_url` and
  catalog credential (`opencode-go` or `opencode-api`) unless `--target` or
  `--credential` override them. It resolves the key on every request, so the
  client only sends a placeholder, and authenticates upstream with
  `x-goog-api-key` for Go or a Bearer token for API (`bridge_auth = "bearer"`).
  It also answers Gemini model-list requests (`GET .../models`) with the
  selected provider's catalog models for clients that follow the base URL.

  **Only the Antigravity CLI is supported — not the Gemini desktop app.**
  The Antigravity panel inside the Gemini desktop app does not honor a custom
  Gemini base URL in API-key mode: writing `modelProvider: "gemini"` to its
  `~/.gemini/antigravity/settings.json` leaves it stuck on "Loading
  models...". Bridge modes therefore leave that file on the Google account
  and remove any stale override, so the panel keeps showing Google-account
  models. Use the Antigravity CLI (`antigravity` / `agy` wrapper) or Orca's
  Antigravity chat (which launches the CLI over ACP) for OpenCode Go or
  OpenCode API; the desktop app's Antigravity panel is not a supported
  surface. For ACP clients (Orca's Antigravity chat), the `agy` shim
  proxies ACP in bridge modes: it advertises the active provider's catalog
  models with their names instead of agy's built-in Gemini list, translates
  a picked model into one of agy's built-in carrier model families, and the
  bridge maps the carrier back to that model. In Gemini API-key mode agy does
  not offer its `auto` permission mode, so the proxy also adds Orca's
  "Approve for me" (`auto`) mode: choosing it switches agy to `accept-edits`
  and the proxy answers agy's remaining permission requests with the allow
  option itself. Built-in Gemini model ids from other clients (e.g.
  `gemini-3.1-pro-preview` or `gemini-2.5-pro`) map into the active
  provider's catalog list — carrier families by index, others to its
  configured model (`plugpanel model antigravity go <slug>` or `... api
  <slug>`) — while real bridged model ids pass through. `--port`,
  `--provider`, `--target` and `--credential` override the defaults. With
  `--wrap`, `agy` as well as `antigravity` is wrapped.
- **GitHub Copilot CLI**. Sets `model` in `settings.json` (`$COPILOT_HOME`,
  default `~/.copilot`). GitHub-hosted and BYOK models coexist, so switching
  to OpenCode Go, OpenCode API or OpenRouter also adds that provider and model
  to `providers.json` when they are missing, with an `apiKeyCommand` that runs
  `plugpanel key`; an entry you already have is never touched. OpenCode API
  adds an `opencode` OpenAI-compatible entry pointing at
  `https://opencode.ai/inference/openai/v1`. BYOK models are
  selected as `<entry name>/<model>`. One-shots pass `--model` and point
  `COPILOT_PROVIDERS_CONFIG` at a copy with the entry, leaving your
  `providers.json` alone. Launches unset the legacy
  `COPILOT_PROVIDER_BASE_URL` / `COPILOT_PROVIDER_API_KEY`, which would
  otherwise take over.

Writes go through symlinks, so files managed by home-manager, stow or chezmoi
stay linked to your dotfiles repository. Every write is atomic and keeps the
file's permissions.

## Desktop app

`packages.plugpanel-desktop` is a small native app (Tauri) built on the
same engine:

- **Menu bar / tray icon** with one sub-menu per installed harness: its
  providers, the current one ticked. Clicking one switches it, exactly like
  `plugpanel use`, and a notification says what changed. The menu re-reads
  every harness's config every 20 seconds, so CLI switches show up too.
- **Open routing page…** shows the drag-to-link page in a native window. Its
  server runs inside the app on a private port with its own token, so there
  is no separate `plugpanel ui` to keep running or up to date.
- When Nix installs a newer build, the menu offers to restart into it.

With home-manager, set `programs.plugpanel.desktop.enable = true;`. On macOS
the package holds `Plugpanel.app` under `Applications/`; link it into
`~/Applications` however your setup links Nix apps. `plugpanel-desktop
--print-menu` prints what the menu would show, without a GUI.

## Nix and home-manager

```nix
{
  inputs.plugpanel.url = "github:R3-da/plugpanel";

  # in your home-manager configuration:
  imports = [ inputs.plugpanel.homeManagerModules.default ];
  programs.plugpanel = {
    enable = true;
    shims.wrap = true;               # claude/codex/... inject keys on launch
    harnesses = {                    # installed, and launched by store path
      claude = pkgs.claude-code;
      codex = pkgs.codex;
    };
    # Machine-specific values, generated into ~/.config/plugpanel/catalog.toml:
    settings.credentials.opencode-go.sources = [
      { file = config.sops.secrets.opencode_go_api_key.path; }
    ];
    # Models you want to edit without a rebuild, in your dotfiles:
    catalogFile = "${config.home.homeDirectory}/dotfiles/plugpanel.toml";
  };
}
```

With `shims.wrap`, the wrappers take over the profile's `claude`, `codex`,
… entries, so list the harnesses in `harnesses`: plugpanel then launches them
by store path, and the rest of each package stays on PATH.

The module installs the package, writes `~/.config/plugpanel/catalog.toml`
(with `catalogFile` as an `include`), and builds the shims from the built-in
catalog plus `settings`. It sets `settings.self` to the profile's
`bin/plugpanel`, so commands written into config files survive upgrades and
garbage collection. Providers that exist only in `catalogFile` get no
one-shot shims; run `plugpanel install-shims` for those.

A catalog can `include` other catalogs. They are merged before the
including file's own keys: `include = ["~/dotfiles/plugpanel.toml"]`.
`nix build` runs the test suite.

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md). In short: every tool comes from the
project's dev shell (`direnv allow`, or `nix develop -c ...`), and

```sh
cd rust && cargo build && cargo test   # build, then every test
nix flake check                        # what CI runs
```

`dev <args>` runs this checkout's plugpanel against a sandboxed home.
Changes are listed in [CHANGELOG.md](CHANGELOG.md); planned work is in
[TODO.md](TODO.md).

## License

[MIT](LICENSE)
