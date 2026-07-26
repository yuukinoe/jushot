{
  description = "hyprshot-rs: multi-monitor ShareX-style screenshot tool for Hyprland";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; };
      in
      {
        devShells.default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            pkg-config
            cargo
            rustc
            rust-analyzer
            rustfmt
          ];
          buildInputs = with pkgs; [
            gtk4
            gtk4-layer-shell
            glib
            cairo
            pango
            gdk-pixbuf
            graphene
            vulkan-loader
            wayland
            wayland-protocols
            # runtime tools this project shells out to
            grim
            wl-clipboard
            libnotify
          ];

          # helps pkg-config / bindgen find headers for gtk4-layer-shell-sys
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ pkgs.gtk4 pkgs.gtk4-layer-shell ];
        };

        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "hyprshot-rs";
          version = "0.1.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = with pkgs; [ pkg-config ];
          buildInputs = with pkgs; [
            gtk4
            gtk4-layer-shell
            glib
            cairo
            pango
            gdk-pixbuf
            vulkan-loader
            wayland
          ];
        };
      });
}
