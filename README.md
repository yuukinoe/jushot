# jushot

Własny, wielomonitorowy odpowiednik ShareX dla Hyprlanda, napisany w Ruście.

## Jak to działa (architektura)

1. **Capture**: wbudowany `libwayshot` przechwytuje wszystkie wyjścia jako
   jeden spójny obraz według układu z compositora. Na aktualnym Hyprlandzie
   preferuje protokół `ext-image-copy-capture`, a na starszych compositorach
   potrafi użyć `wlr-screencopy`. Osobny program `grim` nie jest potrzebny.
   Przed właściwym overlayem aplikacja pokazuje na jedną
   klatkę mały czerwony znacznik na każdym wyjściu. Dzięki temu wykrywa i
   naprawia kolejność kanałów R/B osobno dla każdego monitora. Maleńki
   obszar znacznika jest następnie uzupełniany sąsiednimi pikselami, dzięki
   czemu start wymaga tylko jednego pełnego zrzutu wszystkich ekranów.
2. **Layout**: informacje o położeniu, rozmiarze i skali monitorów są
   pobierane bezpośrednio z Waylanda. `jushot` nie wymaga `hyprctl`.
3. **Overlay**: dla *każdego* monitora tworzone jest osobne okno
   `wlr-layer-shell` w warstwie `Overlay` (ponad wszystkim), zakotwiczone do
   wszystkich 4 krawędzi tego monitora — to naprawia dokładnie ten problem,
   który masz z Satty (Satty to zwykłe okno GTK fullscreenowane na jednym
   monitorze, więc na resztę ekranów się po prostu nie pokazuje).
4. **Wspólny stan**: wszystkie okna dzielą jeden `Rc<RefCell<AppState>>` ze
   współrzędnymi w globalnym układzie logicznym Waylanda. Dzięki temu
   zaznaczenie myszką swobodnie przechodzi między
   monitorami — każde okno rysuje tylko tę część zaznaczenia/adnotacji,
   która wypada w jego granicach.
5. **Toolbar** rysowany jest bezpośrednio na płótnie (nie jako osobne okno) —
   osobne okno GTK wylądowałoby w warstwie `top`, czyli **pod** naszym
   overlayem `Overlay`, i byłoby niewidoczne/nieklikalne.

## Sterowanie (klawisze takie same jak w Twoim configu Satty)

- `p` / `c` — narzędzie zaznaczenia (odpowiednik "pointer"/"crop")
- rolka myszy przy aktywnym `Select` — zmień powiększenie okrągłej lupy
  pikselowej (`4×`–`24×`)
- `r` — prostokąt
- `z` — strzałka
- `u` — blur/pikselacja
- `t` — tekst (pisz, `Enter` zatwierdza, `Escape` czyści bieżący tekst)
- `s` — stepper: klikaj, aby dodawać numerowane znaczniki `1`, `2`, `3`…
  Usunięcie znacznika klawiszem `Delete` automatycznie przenumerowuje kolejne.
- `1`–`6` — kolor z palety (jak w Twoim `color-palette.palette`)
- `Enter` — kopiuj zaznaczenie do schowka i zakończ (jak Twój
  `actions-on-enter = ["save-to-clipboard"]`)
- `Escape` — anuluj i zamknij bez zapisu
- `PPM` — anuluj aktualnie przeciągane narzędzie lub wpisywany tekst; jeśli
  żadna operacja nie trwa, anuluj cały zrzut
- `LPM` na istniejącej adnotacji przy aktywnym tym samym narzędziu —
  zaznacz i przeciągnij element; przerywana ramka pokazuje zaznaczenie
- `Delete` — usuń zaznaczoną adnotację

## Color picker

```bash
jushot --color-picker
```

Uruchamia ten sam wielomonitorowy capture i okrągłą lupę pikselową, ale bez
narzędzi do adnotacji. Kliknięcie piksela kopiuje jego kolor do schowka.
Domyślny format to **HEX**; na górnym pasku można wybrać **HEX**, **RGB**,
**HSL** albo **CMYK**. Skróty `1`–`4` wybierają format, rolka zmienia
powiększenie lupy, `Enter` kopiuje aktualnie wskazany piksel, a `Escape` lub
PPM anuluje.

Po zaznaczeniu myszką pojawia się mini-toolbar pod (albo nad, jeśli brak
miejsca) zaznaczeniem: **Zapisz / Kopiuj / Rect / Strzałka / Blur / Tekst /
Gotowe / Anuluj**.

## Budowanie (NixOS)

```bash
nix develop
cargo build --release
./target/release/jushot
```

Dołączony `flake.nix` ma `devShell` ze wszystkim czego trzeba (gtk4,
gtk4-layer-shell, libgbm, wl-clipboard, libnotify). Przechwytywanie ekranu
jest wbudowane przez `libwayshot`, więc osobny program `grim` nie jest
potrzebny. Jest też
`packages.default` do zbudowania paczki — zanim zadziała, musisz raz
odpalić `cargo generate-lockfile` (albo `cargo build`) w środowisku z
internetem, żeby powstał `Cargo.lock`, bo `buildRustPackage` go wymaga.

## Wysyłanie gotowego programu

Plik `target/release/jushot` jest przeznaczony dla lokalnego środowiska Nix
i odwołuje się do bibliotek w `/nix/store`. Do wysłania komuś zbuduj
samodzielny AppImage:

```bash
nix bundle --bundler github:ralismark/nix-appimage .#default
mkdir -p dist
cp -L jushot.AppImage dist/jushot-x86_64.AppImage
```

Do odbiorcy wyślij zwykły plik `dist/jushot-x86_64.AppImage` (nie symlink
`jushot.AppImage`). Odbiorca uruchamia go:

```bash
chmod +x jushot-x86_64.AppImage
./jushot-x86_64.AppImage
```

AppImage jest przeznaczony dla 64-bitowego Linuksa i sesji Wayland.

## Szybki proces rezydentny

Pierwsze wywołanie `jushot` automatycznie uruchamia lekki proces rezydentny.
Po zamknięciu zrzutu proces pozostaje w tle z rozgrzanym GTK/GDK, a kolejne
wywołania tylko wysyłają mu aktywację. Nie wymaga to usługi systemowej ani
zmiany wpisu `bind` w Hyprlandzie. Na testowym układzie czterech monitorów
ciepła aktywacja dochodziła do gotowego overlayu zwykle w około 92–102 ms;
większość tego czasu zajmuje compositorowi samo przechwycenie czterech wyjść.

Proces można zakończyć ręcznie, na przykład przed podmianą AppImage:

```bash
./jushot-x86_64.AppImage --quit
```

Szczegółowe timestampy każdego etapu startu włącza zmienna:

```bash
JUSHOT_PROFILE=1 ./jushot-x86_64.AppImage
```

## Bindowanie w Hyprlandzie

```conf
bind = SUPER SHIFT, S, exec, /path/to/jushot
bind = SUPER SHIFT, C, exec, /path/to/jushot --color-picker
```

## Czego brakuje / uproszczenia, o których warto wiedzieć

- **Blur w podglądzie na żywo** jest tylko szarym placeholderem — właściwa
  pikselacja liczona jest raz, dopiero przy eksporcie, na finalnym wycinku
  obrazu. Taniej obliczeniowo, ale nie zobaczysz efektu "na żywo" podczas
  przeciągania.
- **Mieszane skalowanie monitorów**: `libwayshot` renderuje cały logiczny
  układ z jedną skalą równą największej skali monitora. Podgląd, zaznaczenie
  i eksport używają tej samej transformacji.
- **Tekst wymaga fontu DejaVu Sans Bold** pod jedną ze standardowych ścieżek
  (`/usr/share/fonts/...`). Na NixOS może być potrzebne dodanie
  `dejavu_fonts` do systemowych fontów albo zmiana ścieżki w
  `export.rs::FONT_CANDIDATES`.
- **Brak undo** dla adnotacji (da się łatwo dodać: `Vec::pop()` na
  `state.annotations` pod jakimś klawiszem, np. `Ctrl+Z`).
- Automatyczne testy sprawdzają składanie geometrii monitorów, również dla
  ujemnych współrzędnych i różnych skal. Pełny capture wymaga uruchomienia
  w prawdziwej sesji Wayland/Hyprland.
