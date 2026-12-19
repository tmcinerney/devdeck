{ pkgs, ... }: {
  packages = with pkgs; [ cargo rustc clippy rustfmt ];
}
