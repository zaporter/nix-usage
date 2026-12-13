{
  description = "System-wide execution history for Nix store binaries";
  inputs.nixpkgs.url = "nixpkgs/nixos-26.11";

  outputs = { self, nixpkgs }:
    let
      inherit (nixpkgs) lib;
      eachSystem = lib.genAttrs [ "x86_64-linux" "aarch64-linux" ];
      forPkgs = f: eachSystem (system: f nixpkgs.legacyPackages.${system});
    in {
      packages = forPkgs (pkgs: {
        default = pkgs.callPackage ./package.nix { };
        nix-usage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      });

      devShells = forPkgs (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.default ];
          BPF_HEADERS = "${pkgs.linuxHeaders}/include";
          packages = with pkgs; [ rustfmt clippy sqlite ];
        };
      });

      nixosModules.default = import ./module.nix self;
      checks = forPkgs (pkgs: {
        package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        vm = pkgs.testers.runNixOSTest (import ./test.nix self);
      });
    };
}
