{
  description = "plugpanel: switch coding-agent harnesses between subscriptions, OpenCode Go and OpenRouter";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: rec {
        # The plugpanel CLI. Its build runs every test (rust/plugpanel/tests).
        plugpanel = pkgs.callPackage ./nix/package-rust.nix { };
        # The desktop app (menu bar switch + routing page window).
        plugpanel-desktop = pkgs.callPackage ./nix/package-desktop.nix { };
        default = plugpanel;
      });

      # Everything the project needs to build and test comes from here, not
      # from the host: `direnv allow` (see .envrc) or `nix develop`.
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages =
            with pkgs;
            [
              # The plugpanel crate (rust/plugpanel)
              cargo
              rustc
              clippy
              rustfmt
              rust-analyzer
              # Advisories for rust/Cargo.lock: the check CI's audit job runs.
              cargo-audit
              # Desktop app (rust/desktop): the Tauri CLI
              cargo-tauri
            ]
            # The desktop app's webview and tray on Linux (macOS uses its SDK).
            ++ lib.optionals stdenv.hostPlatform.isLinux [
              pkg-config
              webkitgtk_4_1
              gtk3
              libsoup_3
              librsvg
              libayatana-appindicator
              openssl
            ];
          # rust-analyzer finds the standard library sources here.
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
        };

        # README media (scripts/capture_media.py): Playwright, Pillow and a
        # browser. nix develop .#media -c python scripts/capture_media.py
        media =
          let
            chrome =
              (import nixpkgs {
                inherit (pkgs.stdenv.hostPlatform) system;
                config.allowUnfreePredicate = p: nixpkgs.lib.getName p == "google-chrome";
              }).google-chrome;
          in
          pkgs.mkShell (
            {
              packages = [
                (pkgs.python3.withPackages (ps: [
                  ps.playwright
                  ps.pillow
                ]))
              ];
              PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = "true";
            }
            # Linux: Playwright's own browsers; macOS: Chrome (nixpkgs ships
            # no Playwright browsers for Darwin).
            // (
              if pkgs.stdenv.hostPlatform.isDarwin then
                { CHROME = "${chrome}/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"; }
              else
                { PLAYWRIGHT_BROWSERS_PATH = "${pkgs.playwright-driver.browsers}"; }
            )
          );
      });

      # `nix flake check` builds both packages; the CLI build runs every test.
      checks = forAll (pkgs: {
        plugpanel = self.packages.${pkgs.stdenv.hostPlatform.system}.plugpanel;
        plugpanel-desktop = self.packages.${pkgs.stdenv.hostPlatform.system}.plugpanel-desktop;
      });

      overlays.default = final: _prev: {
        plugpanel = final.callPackage ./nix/package-rust.nix { };
      };

      homeManagerModules.default = import ./nix/hm-module.nix self;

      formatter = forAll (pkgs: pkgs.nixfmt);
    };
}
