## Downloads

| | CLI (`plugpanel`) | Desktop app |
| --- | --- | --- |
| **macOS** (Apple silicon + Intel) | `plugpanel-@TAG@-universal-macos.tar.gz` | `Plugpanel_@VERSION@_universal.dmg` |
| **Linux x86_64** | `plugpanel-@TAG@-x86_64-linux.tar.gz` | `.deb` / `.rpm` / `.AppImage` (`amd64`, `x86_64`) |
| **Linux arm64** | `plugpanel-@TAG@-aarch64-linux.tar.gz` | `.deb` / `.rpm` / `.AppImage` (`arm64`, `aarch64`) |
| **Windows x86_64** (experimental) | `plugpanel-@TAG@-x86_64-windows.zip` | `Plugpanel_@VERSION@_x64-setup.exe` or `.msi` |

The Linux CLI is a static binary that runs on any distribution. Check downloads against `SHA256SUMS`.

- **macOS:** the app is signed ad hoc but not notarized yet. After copying it to Applications, run `xattr -dr com.apple.quarantine "/Applications/Plugpanel.app"` once.
- **Windows (experimental):** builds and passes its unit tests in CI, but hasn't been used on a real Windows machine yet. The downloads aren't code-signed, so SmartScreen warns on first run ("More info" → "Run anyway"). The desktop app needs WebView2, which Windows 10 and 11 include. Please [report](https://github.com/R3-da/plugpanel/issues) what works and what doesn't.

Nix: `nix profile install github:R3-da/plugpanel/@TAG@` (CLI) or `...#plugpanel-desktop`, or the home-manager module; see the [README](https://github.com/R3-da/plugpanel#readme).
