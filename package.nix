{ lib, rustPlatform, pkg-config, llvmPackages, libbpf, sqlite, elfutils, zlib, linuxHeaders }:
rustPlatform.buildRustPackage {
  pname = "nix-usage";
  version = "0.1.0";
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./build.rs ./src ];
  };
  cargoLock.lockFile = ./Cargo.lock;
  nativeBuildInputs = [ pkg-config llvmPackages.clang-unwrapped ];
  BPF_HEADERS = "${linuxHeaders}/include";
  buildInputs = [ libbpf sqlite elfutils zlib ];
  meta = {
    description = "Execution history and package usage for the Nix store";
    mainProgram = "nix-usage";
    platforms = [ "x86_64-linux" "aarch64-linux" ];
  };
}
