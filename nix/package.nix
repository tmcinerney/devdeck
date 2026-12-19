{
  lib,
  stdenv,
  rustPlatform,
  installShellFiles,
}:

rustPlatform.buildRustPackage {
  pname = "devdeck";
  version = "0.1.0";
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

  # The tests talk to sockets and temp folders only; they run in the sandbox.

  meta = {
    description = "One terminal view across every running devenv stack";
    mainProgram = "devdeck";
    license = lib.licenses.mit;
    homepage = "https://github.com/tmcinerney/devdeck";
    platforms = lib.platforms.unix;
  };
}
