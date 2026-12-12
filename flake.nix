{
  description = "lettergen: print addresses from a CSV onto envelopes";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
  };

  # Based on https://github.com/oxalica/rust-overlay
  outputs = { self, nixpkgs, rust-overlay, flake-utils, crane, ... }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };

        # Toolchain pinned by rust-toolchain.toml
        rustToolchain = pkgs.pkgsBuildHost.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
        craneLib = (crane.mkLib pkgs).overrideToolchain rustToolchain;

        inputs = import ./nix/inputs.nix { inherit pkgs; };
        runtimeLibraryPath = pkgs.lib.makeLibraryPath inputs.runtimeInputs;

        commonArgs = {
          src = craneLib.cleanCargoSource ./.;
          strictDeps = true;
          nativeBuildInputs = inputs.buildInputs;
        };

        cargoArtifacts = craneLib.buildDepsOnly commonArgs;

        lettergen = craneLib.buildPackage (commonArgs // {
          inherit cargoArtifacts;
          # The window's libraries are dlopen'd, so they never show up as NEEDED; add them to the
          # rpath after fixup has shrunk it.
          postFixup = ''
            patchelf --add-rpath ${runtimeLibraryPath} $out/bin/lettergen
          '';
        });
      in
      {
        packages.default = lettergen;

        devShells.default = craneLib.devShell {
          inputsFrom = [ lettergen ];
          LD_LIBRARY_PATH = runtimeLibraryPath;
          RUST_BACKTRACE = 1;
        };
      });
}
