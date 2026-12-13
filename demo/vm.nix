self:
let
  test = import ../test.nix self;
in {
  name = "nix-usage-demo";
  nodes.machine = {
    imports = [ test.nodes.machine ./tools.nix ];
  };

  testScript = ''
    machine.wait_for_unit("nix-usage.service")
    machine.wait_until_succeeds("journalctl -u nix-usage | grep 'Listening on'", timeout=20)
    machine.succeed("""
      su - reader -c '
        set -e
        for i in {1..48}; do rg NAME /etc/os-release; done
        for i in {1..32}; do git --version; done
        for i in {1..19}; do fd --version; done
        for i in {1..12}; do eza --version; done
        for i in {1..8}; do fzf --version; done
        for i in {1..4}; do tree --version; done
        tree --version
        eza -a
        git --version
        fd --version
        echo VERSION | xargs -I@ rg @ /etc/os-release
        true
      ' >/dev/null
    """)
    machine.wait_until_succeeds("nix-usage stats --uid 1000 --package ripgrep | grep -P 'bin/rg\\t49\\t'", timeout=10)
    machine.succeed("nix-usage unused --uid 1000 | grep '^btop'")
    machine.succeed("systemctl stop nix-usage")
    machine.succeed("sqlite3 /var/lib/nix-usage/usage.db \".backup /tmp/demo.db\"")
    # A read-only snapshot in the Nix store cannot create WAL sidecars.
    machine.succeed("sqlite3 /tmp/demo.db 'PRAGMA journal_mode=DELETE;'")
    machine.copy_from_machine("/tmp/demo.db")
  '';
}
