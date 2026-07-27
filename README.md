# jushot

Screenshot and annotation tool for Hyprland.

jushot supports multi-monitor selections, rectangles, arrows, text,
pixelation, numbered steps, and pixel color picking. Capture is handled by
`libwayshot`; `grim` is not required.

## Build

```sh
nix develop
cargo build --release
```

Run it with:

```sh
./target/release/jushot
```

Build the Nix package:

```sh
nix build
./result/bin/jushot
```

## Usage

```text
p / c       select
r           rectangle
z           arrow
u           pixelate
t           text
s           numbered step
1–6         color
Delete      remove the selected annotation
Enter       copy and finish
Escape      cancel
mouse wheel change loupe zoom
```

An annotation can be moved by selecting the same tool and dragging it.
Right-click cancels the current operation, or closes jushot when idle.
Deleting a numbered step renumbers the remaining steps.

## Color picker

```sh
jushot --color-picker
```

Click to copy the pixel under the cursor. Available formats are HEX, RGB, HSL,
and CMYK. HEX is selected by default.

```text
1–4         select output format
mouse wheel change loupe zoom
Enter       copy the current pixel
Escape      cancel
```

## Clipboard only

```sh
jushot --no-save
```

The editor works normally, but completing a selection only copies the PNG to
the clipboard and does not create a file.

## AppImage

```sh
./build_appimage.sh
```

The resulting file is written to:

```text
dist/jushot-x86_64.AppImage
```

## Resident process

The first invocation starts a resident process and opens the overlay. Closing
the overlay leaves the process running so later captures do not have to
initialize GTK again.

Stop it with:

```sh
jushot --quit
```

Print startup timings with:

```sh
JUSHOT_PROFILE=1 jushot
```

## Notes

- `wl-copy` is used for clipboard output.
- `notify-send` is used for notifications.
- The Nix package and AppImage include DejaVu Sans for consistent annotation
  rendering.
- Mixed-scale monitor layouts use the largest output scale for the combined
  capture.
- Pixelation is applied during export; the live overlay only shows a
  placeholder.

## Contributing

Pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
