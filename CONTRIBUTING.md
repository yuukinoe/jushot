# Contributing

Changes are accepted through pull requests.

Before opening a pull request:

```sh
cargo fmt --check
nix develop -c cargo test
```

Keep commits focused and describe what changed and why. Bug fixes should
include a regression test when practical.

By submitting a contribution for inclusion in jushot, you agree to license it
under the Apache License 2.0. You retain authorship of your contribution.

Release verification for v1.0.0-rc.15: run `cargo fmt --all -- --check`, `cargo test`, and `cargo clippy --all-targets -- -D warnings` on a system with GTK4 and gtk4-layer-shell development libraries. Verify Ctrl+S flattened PNG export, text OCR, and preset dispatch against an already-running resident.

Additional v1.0.0-rc.15 checks: select a single-window scrollable viewport, append at 25%, 50%, and 75% movement, confirm unmatched frames are rejected, test display reconfiguration mid-capture, compare mismatched aspect ratio screenshots, and verify Ctrl+H → Compare.


Before marking v1.0.0 stable, run `./verify-release.sh` on a real Arch/Hyprland
workstation and complete the manual release checklist in README.md.
The rc.1 archive was created in an environment without Rust or a Wayland session.

Screenshot modes: `jushot --output save|clipboard|both`; use Enter to complete annotation.

Full desktop: `jushot --all-monitors`; viewer: `jushot --open-with fin`.


Capture startup optimization (rc.16): verify that overlay pixels match after
rearranging, unplugging and reconnecting a monitor, and that Shift+hover
window selection still activates when metadata arrives asynchronously.
Profile on Hyprland with `JUSHOT_PROFILE=1 jushot --resident` from a
terminal and then invoke subsequent captures from a second terminal.
