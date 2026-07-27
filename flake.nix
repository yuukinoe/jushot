{
  description = "jushot: multi-monitor ShareX-style screenshot tool for Hyprland";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs { inherit system; };
        gtk4WaylandBase = pkgs.gtk4.override {
          broadwaySupport = false;
          cupsSupport = false;
          trackerSupport = false;
          vulkanSupport = false;
          x11Support = false;
        };
        gtk4Wayland = gtk4WaylandBase.overrideAttrs (old: {
          buildInputs =
            builtins.filter (
              input:
              input != pkgs.gst_all_1.gst-plugins-base
              && input != pkgs.gst_all_1.gst-plugins-bad
              && pkgs.lib.getName input != "libepoxy"
            ) old.buildInputs
            ++ [
              pkgs.libdrm
              pkgs.libepoxy
            ];
          mesonFlags = old.mesonFlags ++ [ "-Dmedia-gstreamer=disabled" ];
        });
        gtk4LayerShellWayland = pkgs.gtk4-layer-shell.override {
          gtk4 = gtk4Wayland;
        };
        wrapGAppsHook4Wayland = pkgs.wrapGAppsNoGuiHook.override {
          isGraphical = true;
          gtk3 = gtk4Wayland;
        };
        bundledFontsConf = pkgs.makeFontsConf {
          fontDirectories = [ pkgs.dejavu_fonts ];
        };
      in
      {
        devShells.default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            pkg-config
            cargo
            rustc
            clippy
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
            libgbm
            wayland
            wayland-protocols
            # runtime tools this project shells out to
            wl-clipboard
            libnotify
          ];

          # helps pkg-config / bindgen find headers for gtk4-layer-shell-sys
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [
            pkgs.gtk4
            pkgs.gtk4-layer-shell
            pkgs.libgbm
          ];
        };

        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "jushot-rs";
          version = "0.1.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = with pkgs; [
            pkg-config
            wrapGAppsHook4Wayland
          ];
          buildInputs = [
            gtk4Wayland
            gtk4LayerShellWayland
            pkgs.glib
            pkgs.cairo
            pkgs.pango
            pkgs.gdk-pixbuf
            pkgs.libgbm
            pkgs.wayland
          ];
          preFixup = ''
            gappsWrapperArgs+=(
              --prefix PATH : ${pkgs.lib.makeBinPath [
                pkgs.wl-clipboard
                pkgs.libnotify
              ]}
              --set FONTCONFIG_FILE ${bundledFontsConf}
            )
          '';
          meta = {
            mainProgram = "jushot";
            license = pkgs.lib.licenses.asl20;
          };
        };
      }
    );
}
