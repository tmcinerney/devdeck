{
  lib,
  stdenv,
  rustPlatform,
  installShellFiles,
}:

rustPlatform.buildRustPackage {
  pname = "devdeck";
  # Release Please bumps Cargo.toml; read the version from there so the two never drift.
  version = (lib.importTOML ../Cargo.toml).package.version;
  src = lib.cleanSourceWith {
    src = ../.;
    filter = path: _type: !(lib.hasInfix "/target" path || lib.hasInfix "/.devenv" path);
  };
  cargoLock.lockFile = ../Cargo.lock;
  nativeBuildInputs = [ installShellFiles ];
  # Completions come from the same clap definitions as the command line, so they
  # can't drift from it.
  postInstall = lib.optionalString (stdenv.buildPlatform.canExecute stdenv.hostPlatform) ''
    installShellCompletion --cmd devdeck \
      --bash <($out/bin/devdeck completions bash) \
      --fish <($out/bin/devdeck completions fish) \
      --zsh <($out/bin/devdeck completions zsh)
  '';

  # CI runs the test suite on macOS and Linux; skipping it here saves a second, test-profile
  # compile on every Nix build (CI and each Home Manager switch).
  doCheck = false;

  meta = {
    description = "One terminal view across every running devenv stack";
    mainProgram = "devdeck";
    license = lib.licenses.mit;
    homepage = "https://github.com/tmcinerney/devdeck";
    platforms = lib.platforms.unix;
  };
}
