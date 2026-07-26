# hyprshot-rs

Własny, wielomonitorowy odpowiednik ShareX dla Hyprlanda, napisany w Ruście.

## Jak to działa (architektura)

1. **Capture**: `grim` bez argumentów robi **jedną, atomową** klatkę wszystkich
   wyjść naraz, zszytą w jeden obraz według układu z compositora. Dzięki
   temu żaden monitor "nie się rusza" między zrzutami — to jeden snapshot,
   nie N osobnych.
2. **Layout**: `hyprctl monitors -j` daje pozycję/rozmiar/skalę każdego
   monitora, żeby wyciąć z tego jednego obrazu właściwy fragment dla
   każdego ekranu.
3. **Overlay**: dla *każdego* monitora tworzone jest osobne okno
   `wlr-layer-shell` w warstwie `Overlay` (ponad wszystkim), zakotwiczone do
   wszystkich 4 krawędzi tego monitora — to naprawia dokładnie ten problem,
   który masz z Satty (Satty to zwykłe okno GTK fullscreenowane na jednym
   monitorze, więc na resztę ekranów się po prostu nie pokazuje).
4. **Wspólny stan**: wszystkie okna dzielą jeden `Rc<RefCell<AppState>>` ze
   współrzędnymi w "globalnym" układzie logicznym (tym samym co `x`/`y` z
   `hyprctl`). Dzięki temu zaznaczenie myszką swobodnie przechodzi między
   monitorami — każde okno rysuje tylko tę część zaznaczenia/adnotacji,
   która wypada w jego granicach.
5. **Toolbar** rysowany jest bezpośrednio na płótnie (nie jako osobne okno) —
   osobne okno GTK wylądowałoby w warstwie `top`, czyli **pod** naszym
   overlayem `Overlay`, i byłoby niewidoczne/nieklikalne.

## Sterowanie (klawisze takie same jak w Twoim configu Satty)

- `p` / `c` — narzędzie zaznaczenia (odpowiednik "pointer"/"crop")
- `r` — prostokąt
- `z` — strzałka
- `u` — blur/pikselacja
- `t` — tekst (pisz, `Enter` zatwierdza, `Escape` czyści bieżący tekst)
- `1`–`6` — kolor z palety (jak w Twoim `color-palette.palette`)
- `Enter` — kopiuj zaznaczenie do schowka i zakończ (jak Twój
  `actions-on-enter = ["save-to-clipboard"]`)
- `Escape` — anuluj i zamknij bez zapisu

Po zaznaczeniu myszką pojawia się mini-toolbar pod (albo nad, jeśli brak
miejsca) zaznaczeniem: **Zapisz / Kopiuj / Rect / Strzałka / Blur / Tekst /
Gotowe / Anuluj**.

## Budowanie (NixOS)

```bash
nix develop
cargo build --release
./target/release/hyprshot-rs
```

Dołączony `flake.nix` ma `devShell` ze wszystkim czego trzeba (gtk4,
gtk4-layer-shell, grim, wl-clipboard, libnotify). Jest też
`packages.default` do zbudowania paczki — zanim zadziała, musisz raz
odpalić `cargo generate-lockfile` (albo `cargo build`) w środowisku z
internetem, żeby powstał `Cargo.lock`, bo `buildRustPackage` go wymaga.

## Bindowanie w Hyprlandzie

```conf
bind = SUPER SHIFT, S, exec, /path/to/hyprshot-rs
```

## Czego brakuje / uproszczenia, o których warto wiedzieć

- **Blur w podglądzie na żywo** jest tylko szarym placeholderem — właściwa
  pikselacja liczona jest raz, dopiero przy eksporcie, na finalnym wycinku
  obrazu. Taniej obliczeniowo, ale nie zobaczysz efektu "na żywo" podczas
  przeciągania.
- **Mieszane skalowanie monitorów**: jeśli zaznaczenie zaczyna się na
  monitorze o innej skali niż ten, na którym się kończy, do przeliczenia
  współrzędnych na piksele używana jest skala monitora, na którym zaczyna
  się zaznaczenie. Przy jednakowej skali wszystkich monitorów (Twój
  przypadek: jeden monitor 1440p) nie ma to znaczenia.
- **Tekst wymaga fontu DejaVu Sans Bold** pod jedną ze standardowych ścieżek
  (`/usr/share/fonts/...`). Na NixOS może być potrzebne dodanie
  `dejavu_fonts` do systemowych fontów albo zmiana ścieżki w
  `export.rs::FONT_CANDIDATES`.
- **Brak undo** dla adnotacji (da się łatwo dodać: `Vec::pop()` na
  `state.annotations` pod jakimś klawiszem, np. `Ctrl+Z`).
- Nie mogłem tego skompilować/przetestować w tym środowisku (brak
  Wayland/GTK i realnego Hyprlanda w sandboxie) — kod pisany ręcznie wg
  API `gtk4-rs` 0.9 i `gtk4-layer-shell` 0.4. Nazwy typu
  `KeyboardMode::Exclusive` czy sygnatura `set_monitor` mogą się nieznacznie
  różnić między wersjami crate'a — jeśli `cargo build` się na czymś
  wywali, to najpewniej drobna różnica API, nie błąd logiki.
