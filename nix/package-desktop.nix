{
  lib,
  stdenv,
  rustPlatform,
  cargo-tauri,
  pkg-config,
  wrapGAppsHook3,
  webkitgtk_4_1,
  gtk3,
  libsoup_3,
  librsvg,
  glib-networking,
  openssl,
  libayatana-appindicator,
}:

# Plugpanel desktop app (rust/desktop): a menu bar switch plus the
# routing page in a native window. macOS: "Plugpanel.app" under
# $out/Applications; Linux: the binary with its desktop entry and icons.
# Either way $out/bin/plugpanel-desktop starts it.
rustPlatform.buildRustPackage {
  pname = "plugpanel-desktop";
  version = "0.3.0";

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../rust
    ];
  };
  cargoRoot = "rust";
  buildAndTestSubdir = "rust/desktop";
  cargoLock.lockFile = ../rust/Cargo.lock;

  nativeBuildInputs = [
    cargo-tauri.hook
  ]
  ++ lib.optionals stdenv.hostPlatform.isLinux [
    pkg-config
    wrapGAppsHook3
  ];

  buildInputs = lib.optionals stdenv.hostPlatform.isLinux [
    webkitgtk_4_1
    gtk3
    libsoup_3
    librsvg
    glib-networking
    openssl
    libayatana-appindicator
  ];

  # The engine's tests run in the CLI package; this one only builds the app.
  doCheck = false;

  postInstall = lib.optionalString stdenv.hostPlatform.isDarwin ''
    mkdir -p "$out/bin"
    ln -s "$out/Applications/Plugpanel.app/Contents/MacOS/plugpanel-desktop" "$out/bin/plugpanel-desktop"
  '';

  # The tray icon dlopen()s libayatana-appindicator at run time. Hand its
  # path to the real binary through the GApps wrapper: $out/bin/plugpanel-desktop
  # is only the wrapper, so an rpath patched onto it never reaches the app
  # (it panicked with "Failed to load ayatana-appindicator3" and no tray).
  preFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
    gappsWrapperArgs+=(--prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [ libayatana-appindicator ]})
  '';

  meta = {
    description = "Menu bar switch for coding-agent providers, plus plugpanel's routing page";
    license = lib.licenses.mit;
    mainProgram = "plugpanel-desktop";
    platforms = lib.platforms.darwin ++ lib.platforms.linux;
  };
}
