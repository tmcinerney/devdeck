{
  description = "devdeck - one terminal view across every running devenv stack";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  # Public binary cache that CI fills from main. Nix asks before using a flake's
  # nixConfig unless you're a trusted user; add these to nix.settings to skip the prompt.
  nixConfig = {
    extra-substituters = [ "https://devdeck.cachix.org" ];
    extra-trusted-public-keys = [
      "devdeck.cachix.org-1:YylXdrzBG+//sREgYQRltbw0at1k8SYcnbtjJ3EpQVw="
    ];
  };

  outputs =
    { self, nixpkgs, ... }:
    let
      systems = [
        "aarch64-darwin"
        "x86_64-darwin"
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      # default: the released, prebuilt binary (signed and notarized on macOS), so
      # installing needs no compile. from-source: built from this checkout.
      packages = forAllSystems (
        pkgs:
        let
          src = pkgs.callPackage ./nix/package.nix { };
          bin = pkgs.callPackage ./nix/package-bin.nix { };
        in
        {
          default = if bin != null then bin else src;
          prebuilt = bin;
          from-source = src;
        }
      );

      checks = forAllSystems (pkgs: {
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.from-source;
        prebuilt = self.packages.${pkgs.stdenv.hostPlatform.system}.prebuilt;
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt);

      homeManagerModules = {
        devdeck = import ./nix/home-manager.nix;
        default = self.homeManagerModules.devdeck;
      };
    };
}
