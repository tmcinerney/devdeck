{ pkgs, ... }: {
  # tmux runs the end-to-end tests (cargo test --test e2e) in a real terminal.
  packages = with pkgs; [ cargo rustc clippy rustfmt tmux ];
}
