# Embedded OCR model assets

For normal online builds, `build.rs` automatically downloads and validates the two models and embeds them into the Jushot executable at build time. Once built, **Jushot works offline** and does not need Tesseract, OCR executables, or model files installed.

For offline or sandboxed builds, place `text-detection.rten` and `text-recognition.rten` here before building. For Nix builds, use the model fetch derivations in `flake.nix`.

- Upstream: Robert Knight, [ocrs-models](https://github.com/robertknight/ocrs-models)
- Model URLs (tried in order, all checked against the SHA-256 below): `https://huggingface.co/lukesutor/ocrs/resolve/main/<name>.rten` (byte-identical mirror), `https://github.com/baras-app/ocr-models/raw/refs/heads/main/<name>.rten`, and the original `https://ocrs-models.s3-accelerate.amazonaws.com/<name>.rten` (returns 403 since late 2026).
- Detection SHA-256: `f15cfb56bd02c4bf478a20343986504a1f01e1665c2b3a0ad66340f054b1b5ca`
- Recognition SHA-256: `e484866d4cce403175bd8d00b128feb08ab42e208de30e42cd9889d8f1735a6e`
- Model author considers weights licensed under CC BY-SA 4.0 due to their training data (see [license clarification](https://github.com/robertknight/ocrs-models/issues/34)). Model licensing differs from Jushot source licensing.

The stock `ocrs` recognition model is Latin-focused; Polish diacritics and non-Latin scripts can be recognized poorly or not at all. English text is the primary target.
