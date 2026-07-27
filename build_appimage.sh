nix bundle --bundler github:ralismark/nix-appimage .#default
mkdir -p dist
cp -L jushot.AppImage dist/jushot-x86_64.AppImage
chmod +x dist/jushot-x86_64.AppImage
