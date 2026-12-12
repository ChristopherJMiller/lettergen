# Non-flake entry point (`nix-shell`). Uses the same pinned nixpkgs and
# rust-overlay as flake.nix by reading flake.lock, so both shells stay on the
# locked stable release instead of whatever <nixpkgs> points to.
let
  lock = builtins.fromJSON (builtins.readFile ./flake.lock);
  fetchInput = name:
    let
      node = lock.nodes.${lock.nodes.root.inputs.${name}}.locked;
    in
    builtins.fetchTarball {
      url = "https://github.com/${node.owner}/${node.repo}/archive/${node.rev}.tar.gz";
      sha256 = node.narHash;
    };

  rust-overlay = import (fetchInput "rust-overlay");
in

{ pkgs ? import (fetchInput "nixpkgs") { overlays = [ rust-overlay ]; } }:

let
  inputs = import ./nix/inputs.nix { inherit pkgs; };
in

pkgs.mkShell {
  # Toolchain and components pinned by rust-toolchain.toml
  packages = [ (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml) ] ++ inputs.buildInputs;
  LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath inputs.runtimeInputs;
  RUST_BACKTRACE = 1;
}
