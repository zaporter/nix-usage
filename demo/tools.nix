{ pkgs, ... }: {
  _file = "demo/tools.nix";
  environment.systemPackages = with pkgs; [
    btop
    duf
    eza
    fd
    fzf
    git
    hyperfine
    ripgrep
    sd
    tokei
    tree
    zoxide
  ];
}
