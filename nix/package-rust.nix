{
  lib,
  rustPlatform,
  coreutils,
}:

# The plugpanel CLI. Its build runs every test: the unit tests and the
# black-box behaviour tests in rust/plugpanel/tests, against the binary it built.
rustPlatform.buildRustPackage {
  pname = "plugpanel";
  version = "0.4.0";

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../rust
    ];
  };
  cargoRoot = "rust";
  # Only the CLI crate: the desktop app (rust/desktop) is its own package.
  buildAndTestSubdir = "rust/plugpanel";
  cargoLock.lockFile = ../rust/Cargo.lock;

  # The fake harnesses in the behaviour tests need sh, cat and sleep.
  preCheck = ''
    export PLUGPANEL_TEST_PATH=${coreutils}/bin
  '';

  meta = {
    description = "Switch coding-agent harnesses between subscriptions, OpenCode Go and OpenRouter";
    license = lib.licenses.mit;
    mainProgram = "plugpanel";
    platforms = lib.platforms.unix;
  };
}
