# Contributing

Thanks for helping. Bug reports, harness support and fixes are all welcome.

## Set up

Everything the project needs comes from its own Nix dev shell
([`flake.nix`](flake.nix)): the Rust toolchain and the Tauri CLI for the
desktop app (plus its webview libraries on Linux). Nothing is installed
globally.

```sh
direnv allow            # once; or prefix commands with `nix develop -c`
```

## Layout

| Path | What |
| --- | --- |
| `rust/plugpanel` | The `plugpanel` crate: library (catalog, keys, harness adapters, shims, routing page server) and the CLI |
| `rust/plugpanel/assets` | The built-in catalog and the routing page, embedded in the binary |
| `rust/desktop` | The desktop app (Tauri): menu bar switch + routing page window |
| `rust/plugpanel/tests` | Black-box behaviour tests: drive the real `plugpanel` binary through its CLI, files and HTTP API |
| `nix` | Packages and the home-manager module |
| `scripts/dev` | Run this checkout's plugpanel against a sandboxed home |

## Build and test

```sh
cd rust
cargo build                                   # CLI and desktop app
cargo test -p plugpanel                         # unit and behaviour tests
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
cd ..
nix flake check                               # what CI runs: both packages, sandboxed
```

The behaviour tests in `rust/plugpanel/tests` run the binary Cargo just built
in a temporary `HOME` with fake harness binaries; they never read or write
your real configuration or Keychain.

To try a change by hand:

```sh
dev status              # this checkout's plugpanel, configs in ~/.plugpanel-sandbox
dev --real status       # against your real configs
cd rust && cargo run -p plugpanel-desktop   # the desktop app
```

## Dependencies

No Dependabot or Renovate bot. Updates come in one dependency at a time and
are reviewed like any other change:

- `cargo audit` (in the dev shell) fails CI on a RustSec advisory in
  `rust/Cargo.lock`. `cargo update -p <crate>` moves a single crate.
- GitHub Actions sit on floating major tags (`@v7`), so fixes inside a major
  arrive by themselves; bump a major by hand when a run warns about it.
- `flake.lock` (the toolchain: `rustc`, `cargo`, `cargo-tauri`) and the
  versions in `.github/workflows/release.yml` are bumped deliberately, one at
  a time, never as a wholesale update.

## README media

The screenshots, the model-picker image and the demo GIF in `docs/assets/` come
from a throwaway demo home, never your real setup. After a visible UI change, regenerate them:

```sh
(cd rust && cargo build -p plugpanel)
nix develop .#media -c python scripts/capture_media.py
```

Refresh `docs/assets/social-preview.png` (1280×640) too when the routing UI or
tagline changes; it is the image uploaded under Settings → Social preview.

## Changes

- Behaviour users can see gets a black-box test in `rust/plugpanel/tests`
  (output, exit status, files written, HTTP API). Internals can use unit
  tests next to the code.
- Keep harness quirks documented in the README's "Harness notes".
- Add a line under "Unreleased" in [CHANGELOG.md](CHANGELOG.md).
- Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/)
  (`feat:`, `fix:`, `docs:`, ...).

## Adding a harness

1. Add its section to `rust/plugpanel/assets/default_catalog.toml`.
2. Add an adapter in `rust/plugpanel/src/tools.rs` (`Kind`, `ADAPTERS`, and the
   `set` / `status` / `launch_args` arms) and its switch command in
   `rust/plugpanel/src/shims.rs`.
3. Cover the permanent switch, status and a one-shot launch in
   `rust/plugpanel/tests/harnesses.rs`.
4. Document where it keeps its provider in the README.
