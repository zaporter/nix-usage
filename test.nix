self: {
  name = "nix-usage";
  nodes.machine = { pkgs, lib, ... }: {
    imports = [ self.nixosModules.default ];
    services.nix-usage.enable = true;
    environment.systemPackages = [
      pkgs.hello
      (lib.mkIf true pkgs.jq)
      pkgs.sqlite
      (pkgs.writeShellScriptBin "usage-script" "echo testing")
    ];
    environment.etc."other-version".source =
      "${pkgs.writeShellScriptBin "usage-script" "echo older"}/bin/usage-script";
    users.users.reader = {
      isNormalUser = true;
      uid = 1000;
      extraGroups = [ "nix-usage" ];
    };
  };

  testScript = ''
    machine.wait_for_unit("nix-usage.service")
    machine.wait_until_succeeds("journalctl -u nix-usage | grep 'Listening on'", timeout=20)
    machine.succeed("su - reader -c 'for i in 1 2 3; do hello; done'")
    machine.wait_until_succeeds("su - reader -c 'nix-usage stats --uid 1000 --package hello' | grep -P 'bin/hello\\t3\\t'", timeout=10)
    machine.succeed("nix-usage history --uid 1000 --package hello | grep -P 'bash\\t/nix/store/.*-hello-.*/bin/hello'")
    machine.fail("nix-usage unused --uid 1000 | grep '^hello'")
    machine.succeed("nix-usage unused --uid 1000 | grep '^jq'")
    machine.fail("su -s /bin/sh nobody -c 'nix-usage history'")
    machine.succeed("usage-script")
    machine.wait_until_succeeds("nix-usage history --package usage-script | grep '/bin/usage-script'", timeout=10)
    machine.succeed("$(readlink -f /etc/other-version)")
    machine.wait_until_succeeds("nix-usage stats --package usage-script | grep -P 'bin/usage-script\\t2\\t'", timeout=10)
    machine.succeed("nix-usage stats --exact --package usage-script | grep -c '/nix/store/' | grep -x 2")

    # Hold a write transaction until the new processes have finished. Neither
    # successful execs nor read-only reports may need the writer to progress.
    db = "/var/lib/nix-usage/usage.db"
    machine.succeed(f"""
        (echo 'BEGIN IMMEDIATE;'
         echo '.shell touch /tmp/locked'
         echo '.shell while ! test -e /tmp/release; do sleep 0.1; done'
         echo 'COMMIT;') | sqlite3 {db} >/tmp/locker.log 2>&1 &
    """)
    machine.wait_until_succeeds("test -e /tmp/locked", timeout=5)
    machine.succeed("su - reader -c 'for i in {1..100}; do hello > /dev/null; done'", timeout=10)
    machine.succeed("nix-usage stats --uid 1000 --package hello | grep -P 'bin/hello\\t3\\t'", timeout=5)
    machine.succeed("touch /tmp/release")
    machine.wait_until_succeeds("nix-usage stats --uid 1000 --package hello | grep -P 'bin/hello\\t103\\t'", timeout=10)
    machine.succeed("systemctl stop nix-usage")
    machine.succeed("nix-usage status | grep -P '\\t0\\t0\\t0$'")
    machine.succeed("systemctl start nix-usage")
    machine.wait_until_succeeds("nix-usage status | test $(wc -l) = 3", timeout=10)
    machine.succeed("nix-usage stats --uid 1000 --package hello | grep -P 'bin/hello\\t103\\t'")
  '';
}
