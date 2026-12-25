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
        # GTK MediaFile playback requires GTK's GStreamer backend. Previous
        # builds disabled it, making a native review window impossible.
        gtk4Wayland = pkgs.gtk4;
        gtk4LayerShellWayland = pkgs.gtk4-layer-shell.override {
          gtk4 = gtk4Wayland;
        };
        wrapGAppsHook4Wayland = pkgs.wrapGAppsNoGuiHook.override {
          isGraphical = true;
          gtk3 = gtk4Wayland;
        };
        # gpui (the --gui window) needs Rust 1.100, newer than nixpkgs' default.
        rust = pkgs.rustPackages_1_100;
        # Opened with dlopen() by the --gui window and the Wayland client, so
        # the linker does not record them and they need an explicit rpath.
        dlopenLibs = [
          pkgs.wayland
          pkgs.vulkan-loader
          pkgs.libglvnd
          pkgs.libxkbcommon
        ];
        bundledFontsConf = pkgs.makeFontsConf {
          fontDirectories = [ pkgs.dejavu_fonts ];
        };
      in
      {
        devShells.default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            pkg-config
            rust.cargo
            rust.rustc
            rust.clippy
            rust-analyzer
            rust.rustfmt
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
            libglvnd
            libxkbcommon
            libxcb
            fontconfig
            freetype
            libgbm
            wayland
            wayland-protocols
            # runtime tools this project shells out to
            wl-clipboard
            libnotify
            wf-recorder
            ffmpeg
            pulseaudio # provides pactl for source selection
            gst_all_1.gst-plugins-base
            gst_all_1.gst-plugins-good
            gst_all_1.gst-plugins-bad
            gst_all_1.gst-libav
          ];

          # helps pkg-config / bindgen find headers for gtk4-layer-shell-sys
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath ([
            pkgs.gtk4
            pkgs.gtk4-layer-shell
            pkgs.libgbm
          ] ++ dlopenLibs);
        };

        packages.default = rust.rustPlatform.buildRustPackage {
          pname = "jushot-rs";
          version = "1.0.0-rc.16";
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
            pkgs.libxkbcommon
            pkgs.libxcb
            pkgs.fontconfig
            pkgs.freetype
          ];
          preBuild = ''
            mkdir -p ocr-models
            cp ${pkgs.fetchurl {
              urls = [
                "https://huggingface.co/lukesutor/ocrs/resolve/main/text-detection.rten"
                "https://github.com/baras-app/ocr-models/raw/refs/heads/main/text-detection.rten"
                "https://ocrs-models.s3-accelerate.amazonaws.com/text-detection.rten"
              ];
              hash = "sha256-8Vz7Vr0CxL9HiiA0OYZQSh8B4WZcKzoK1mNA8FSxtco=";
            }} ocr-models/text-detection.rten
            cp ${pkgs.fetchurl {
              urls = [
                "https://huggingface.co/lukesutor/ocrs/resolve/main/text-recognition.rten"
                "https://github.com/baras-app/ocr-models/raw/refs/heads/main/text-recognition.rten"
                "https://ocrs-models.s3-accelerate.amazonaws.com/text-recognition.rten"
              ];
              hash = "sha256-5ISGbUzOQDF1vY0AsSj+sIq0LiCN4w5CzZiJ2PFzWm4=";
            }} ocr-models/text-recognition.rten
          '';
          preFixup = ''
            gappsWrapperArgs+=(
              --prefix PATH : ${pkgs.lib.makeBinPath [
                pkgs.wl-clipboard
                pkgs.libnotify
                pkgs.wf-recorder
                pkgs.ffmpeg
                pkgs.pulseaudio
                pkgs.xdg-utils # opens files and folders from the --gui window
              ]}
              --prefix GST_PLUGIN_SYSTEM_PATH_1_0 : ${pkgs.lib.makeSearchPath "lib/gstreamer-1.0" [
                pkgs.gst_all_1.gst-plugins-base
                pkgs.gst_all_1.gst-plugins-good
                pkgs.gst_all_1.gst-plugins-bad
                pkgs.gst_all_1.gst-libav
              ]}
              --set FONTCONFIG_FILE ${bundledFontsConf}
            )
          '';
          # After fixup, because stripping would shrink the rpath again.
          postFixup = ''
            patchelf --add-rpath ${pkgs.lib.makeLibraryPath dlopenLibs} $out/bin/.jushot-wrapped
          '';
          meta = {
            mainProgram = "jushot";
            license = pkgs.lib.licenses.asl20;
          };
        };
      }
    );
}
