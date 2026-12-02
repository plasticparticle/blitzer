# Omarchy reference files

Verbatim copies from https://github.com/basecamp/omarchy (`master`, fetched
2026-09-13, MIT License © David Heinemeier Hansson, see [LICENSE](LICENSE)). They are the contract blitzer's compat
layer is tested against (`blitzer-core/src/compat.rs`, `theme.rs`):

| File | Used for |
|---|---|
| `omarchy-capture-screenshot` | positional args `[smart|region|windows|fullscreen] [slurp|copy|save] [--editor=…]`, filename convention, `OMARCHY_SCREENSHOT_EDITOR`, the `hyprpicker -r -z` freeze trick, click-snapping rule (area < 20 px²) |
| `omarchy-capture-screenrecording` | flags `--with-desktop-audio --with-microphone-audio --with-webcam --webcam-device= --resolution= --stop-recording`, gpu-screen-recorder argument style (`-w WxH+X+Y`, `-k auto -f 60 -fm cfr -fallback-cpu-encoding yes`, `-a "default_output|default_input" -ac aac`), Waybar signal 8, post-processing (0.1 s trim, loudnorm) |
| `omarchy-capture-text-extraction` | tesseract flags and `OMARCHY_OCR_LANGS` |
| `waybar-screen-recording.sh` | the stock indicator checks `pgrep -f "^gpu-screen-recorder"` — blitzer runs the same binary, so it keeps working |
| `omarchy-notification-send` | argument order `<glyph> <headline> [description] [notify-send options]` |
| `theme-*-colors.toml` | palette parsing fixtures (`mode`, `accent`, `background`, `foreground`, `selection`, named colours) |
| `bindings-utilities.conf` | the default PRINT bindings blitzer-install replaces |

The build prompt for blitzer described older script names
(`omarchy-cmd-screenshot`, a `cursor:no_hardware_cursors` toggle). Those no
longer exist upstream; see ARCHITECTURE.md §2.
