{ lib, rustPlatform }:

# Only the Rust files are in src, so editing the Noctalia plugin (agents/)
# doesn't trigger a rebuild.
rustPlatform.buildRustPackage {
  pname = "agentd";
  version = "0.2.0";
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./src ];
  };
  cargoLock.lockFile = ./Cargo.lock;
  meta = {
    description = "Tracks coding-agent sessions and maps them to niri windows";
    license = lib.licenses.mit;
    mainProgram = "agentd";
  };
}
