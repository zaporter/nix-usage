self:
{ config, lib, pkgs, options, ... }:
let
  cfg = config.services.nix-usage;
  packages = options.environment.systemPackages;
  # Merge each definition as a list so mkIf inside a list is evaluated
  # while we still know which module contributed the package.
  fromDefinition = def: map (pkg: {
    path = toString pkg;
    name = lib.getName pkg;
    source = builtins.unsafeDiscardStringContext (toString def.file);
  }) (packages.type.merge packages.loc [ def ]);
  inventory = pkgs.writeText "nix-usage-inventory.json"
    (builtins.toJSON (lib.concatMap fromDefinition packages.definitionsWithLocations));
  caps = [ "CAP_BPF" "CAP_PERFMON" ];
in {
  options.services.nix-usage = {
    enable = lib.mkEnableOption "system-wide Nix store execution history";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "nix-usage.packages.\${system}.default";
      description = "The nix-usage collector and CLI.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    users.groups.nix-usage = { };
    users.users.nix-usage = { isSystemUser = true; group = "nix-usage"; };
    systemd.services.nix-usage = {
      description = "Record successful Nix store executions";
      wantedBy = [ "multi-user.target" ];
      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} daemon --inventory ${inventory}";
        User = "nix-usage";
        Group = "nix-usage";
        StateDirectory = "nix-usage";
        StateDirectoryMode = "0750";
        UMask = "0027";
        Restart = "on-failure";
        RestartSec = 5;
        CapabilityBoundingSet = caps;
        AmbientCapabilities = caps;
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        RestrictAddressFamilies = [ "AF_UNIX" ];
        LimitMEMLOCK = "infinity";
      };
    };
  };
}
