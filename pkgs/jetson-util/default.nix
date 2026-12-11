{ buildPackages
, cargo
, clippy
, completionShells ? [ "bash" ]
, installShellFiles
, lib
, mkShell
, rust-analyzer-unwrapped
, rustfmt
, rustc
, rustPlatform
, stdenv
,
}:
let
  emulator = stdenv.hostPlatform.emulator buildPackages;
in
rustPlatform.buildRustPackage {
  pname = "jetson-util";
  version = "0.1.0";
  src = ./jetson-util;

  cargoLock.lockFile = ./jetson-util/Cargo.lock;

  nativeBuildInputs = [ installShellFiles ];

  nativeCheckInputs = [ clippy ];

  # Run clippy alongside cargo test. Warnings are informational only;
  # hard rustc errors (e.g. non-exhaustive matches) still fail the build
  # because clippy drives cargo-check under the hood.
  preCheck = ''
    cargo clippy --all-targets --all-features
  '';

  postInstall = ''
    for shell in ${lib.escapeShellArgs completionShells}; do
      ${emulator} $out/bin/jetson-util --config /dev/null completions $shell > jetson-util.$shell
      installShellCompletion jetson-util.$shell
    done
  '';

  meta = {
    description = "Diagnostic utilities for NVIDIA Jetson modules in USB recovery mode";
    mainProgram = "jetson-util";
    platforms = [ "x86_64-linux" ];
  };

  passthru.devShell = mkShell {
    packages = [
      cargo
      clippy
      rust-analyzer-unwrapped
      rustfmt
      rustc
    ];

    env.RUST_SRC_PATH = rustPlatform.rustLibSrc;
  };
}
