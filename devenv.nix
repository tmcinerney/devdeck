{ pkgs, ... }: {
  # tmux drives both dashboard and shell completion tests in a real terminal.
  packages = with pkgs; [ cargo rustc clippy rustfmt tmux bashInteractive zsh fish ];
}
