{
  config,
  lib,
  pkgs,
  ...
}:

let
  inherit (lib)
    mkEnableOption
    mkIf
    mkOption
    types
    ;
  cfg = config.programs.devdeck;
  toml = pkgs.formats.toml { };
  opt =
    type: description:
    mkOption {
      type = types.nullOr type;
      default = null;
      inherit description;
    };
  # Drop unset options (and tables left empty) so devdeck falls back to its defaults.
  prune = lib.filterAttrsRecursive (_: v: v != null);
  settings =
    let
      s = prune cfg.settings;
    in
    if (s.http or { }) == { } then removeAttrs s [ "http" ] else s;
  configFile = pkgs.runCommand "devdeck-config.toml" { } ''
    cp ${toml.generate "devdeck-config.toml" settings} "$out"
    ${lib.getExe cfg.package} config --check "$out" > /dev/null
  '';
in
{
  options.programs.devdeck = {
    enable = mkEnableOption "devdeck, a dashboard and CLI for devenv stacks";

    package = mkOption {
      type = types.package;
      default =
        let
          bin = pkgs.callPackage ./package-bin.nix { };
        in
        if bin != null then bin else pkgs.callPackage ./package.nix { };
      defaultText = lib.literalExpression "the prebuilt release binary (nix/package-bin.nix), else a source build";
      description = "The devdeck package to install. Defaults to the prebuilt release binary, which is signed and notarized on macOS.";
    };

    # Every key devdeck reads, typed, so a typo or a wrong type fails the build.
    # Unset options are left out and devdeck uses its default; DEVDECK_* variables
    # still win at run time.
    settings = {
      pins = opt (types.listOf types.str) "Stack folders always listed, even when stopped.";
      runtime_dirs = opt (types.listOf types.str) "Folders searched for devenv's devenv-* runtime folders.";
      devenv = opt types.str "The devenv binary used for up and down.";
      notify = opt types.bool "Send a desktop notification when a process gives up while the dashboard is open.";
      worktrees = opt types.bool "List stopped worktrees of repos that have a running stack.";
      stuck_after_secs = opt types.ints.positive "Seconds a process may sit in starting or stopping before it is shown as stuck.";
      open_ports = opt (types.listOf types.str) "Port names the o and y keys prefer, in order.";
      http = {
        enabled = opt types.bool "GET each web port to check it answers.";
        interval_secs = opt types.ints.positive "Seconds between HTTP checks.";
        timeout_ms = opt types.ints.positive "HTTP check timeout in milliseconds.";
        ports = opt (types.listOf types.str) "Port names that get an HTTP check.";
        path = opt types.str "Path requested by the HTTP check.";
      };
      logs = {
        history = opt types.ints.unsigned "Lines per process read from devenv's log when the dashboard first shows a stack.";
        keep = opt types.ints.positive "Lines per process kept in memory while the dashboard is open (at least history).";
      };
    };

    skillDirs = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [ ".claude/skills" ];
      description = ''
        Folders, relative to home, where agent harnesses load skills. Each gets a
        devdeck/SKILL.md that tells the agent to run `devdeck skill`, so it never
        goes stale.
      '';
    };
  };

  config = mkIf cfg.enable {
    home.packages = [ cfg.package ];

    # Only written when something is set, so `e` in the dashboard (or a hand-edited
    # file) still works for people who don't manage settings here.
    xdg.configFile."devdeck/config.toml" = mkIf (settings != { }) {
      source = configFile;
    };

    home.file = lib.listToAttrs (
      map (dir: {
        name = "${dir}/devdeck/SKILL.md";
        value.source = pkgs.runCommand "devdeck-skill" { } ''
          mkdir -p "$TMPDIR/s"
          ${lib.getExe cfg.package} skill --install "$TMPDIR/s" > /dev/null
          cp "$TMPDIR/s/devdeck/SKILL.md" "$out"
        '';
      }) cfg.skillDirs
    );
  };
}
