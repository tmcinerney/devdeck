# devdeck from its GitHub release: the prebuilt binary, signed and notarized on macOS.
# nix/release.json names the release and its archive hashes; the release workflow
# updates it after each release. Returns null on a system the release doesn't cover.
{
  lib,
  stdenvNoCC,
  fetchurl,
  installShellFiles,
  autoPatchelfHook,
  stdenv,
}:

let
  release = lib.importJSON ./release.json;
  system = stdenvNoCC.hostPlatform.system;
  target = release.targets.${system} or null;
  name = "devdeck-v${release.version}-${target}";
in
if target == null then
  null
else
  stdenvNoCC.mkDerivation {
    pname = "devdeck";
    inherit (release) version;
    src = fetchurl {
      url = "https://github.com/tmcinerney/devdeck/releases/download/v${release.version}/${name}.tar.gz";
      hash = release.hashes.${system};
    };
    sourceRoot = name;

    nativeBuildInputs = [
      installShellFiles
    ]
    ++ lib.optional stdenvNoCC.hostPlatform.isLinux autoPatchelfHook;
    # The Linux build links glibc dynamically; autoPatchelf points it at Nix's.
    buildInputs = lib.optional stdenvNoCC.hostPlatform.isLinux stdenv.cc.cc.lib;

    # AIDEV-NOTE: never let Nix touch the macOS binary. Stripping or rewriting its
    # load commands would invalidate the Developer ID signature and notarization.
    dontStrip = true;
    dontFixup = stdenvNoCC.hostPlatform.isDarwin;

    installPhase = ''
      runHook preInstall
      install -Dm755 devdeck "$out/bin/devdeck"
      runHook postInstall
    '';

    # Completions come from running the binary, so on Linux they wait until autoPatchelf
    # (in fixup) has made it runnable; on macOS fixup is skipped, so they run after install.
    ${if stdenvNoCC.hostPlatform.isDarwin then "postInstall" else "postFixup"} =
      lib.optionalString (stdenvNoCC.buildPlatform.canExecute stdenvNoCC.hostPlatform) ''
        installShellCompletion --cmd devdeck \
          --bash <($out/bin/devdeck completions bash) \
          --fish <($out/bin/devdeck completions fish) \
          --zsh <($out/bin/devdeck completions zsh)
      '';

    doInstallCheck = stdenvNoCC.hostPlatform.isDarwin;
    installCheckPhase = ''
      /usr/bin/codesign --verify --strict "$out/bin/devdeck"
    '';

    meta = {
      description = "One terminal view across every running devenv stack";
      mainProgram = "devdeck";
      license = lib.licenses.mit;
      homepage = "https://github.com/tmcinerney/devdeck";
      sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
      platforms = builtins.attrNames release.targets;
    };
  }
