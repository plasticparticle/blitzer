-- blitzer — Hyprland bindings (appended by blitzer-install to ~/.config/hypr/bindings.lua).
--
-- Omarchy 4 configures Hyprland in Lua; bindings.lua is the user file it
-- loads after its own defaults, so unbinding here wins. Omarchy's defaults
-- (default/hypr/bindings/utilities.lua):
--   PRINT              → omarchy-capture-screenshot
--   ALT + PRINT        → omarchy-capture-screenrecording / menu
--   SUPER + PRINT      → colour picker (hyprpicker)   ← left alone
--   SUPER CTRL + PRINT → omarchy-capture-text
-- The block below overrides the capture ones with blitzer; remove it to go back.

-- --- blitzer begin ---
hl.unbind("PRINT")
hl.unbind("ALT + PRINT")
hl.unbind("SUPER + CTRL + PRINT")
o.bind("PRINT", "Screenshot", "blitzer capture --compat smart")
o.bind("SHIFT + PRINT", "Screenshot of a window", "blitzer capture --compat windows")
o.bind("CTRL + PRINT", "Screenshot of the display", "blitzer capture --compat fullscreen")
o.bind("SUPER + SHIFT + PRINT", "Screenshot to clipboard only", "blitzer capture region --no-save")
o.bind("SUPER + CTRL + PRINT", "Extract text (OCR) from screenshot", "blitzer ocr region --copy")
o.bind("ALT + PRINT", "Screenrecording", "blitzer record --compat")
o.bind("ALT + SHIFT + PRINT", "Screenrecording with audio", "blitzer record --compat --with-desktop-audio --with-microphone-audio")
o.bind("SUPER + ALT + PRINT", "Pause or resume recording", "blitzer record pause")
o.bind("SUPER + ALT + COMMA", "Edit last capture", "blitzer edit")
-- Omarchy's own screenshot flow opens this editor. hl.env is used rather than
-- an envs.conf line because the keybind dispatcher does not see hyprctl setenv.
hl.env("OMARCHY_SCREENSHOT_EDITOR", "blitzer-editor")
-- The editor floats centred above the tiled windows and stays pinned (on every
-- workspace) until it is closed. It sizes itself to the screenshot, capped at
-- the monitor, so no size is set here. It is always fully opaque: colours
-- seen through a translucent window are not the colours exported.
o.window("^org\\.omarchy\\.Blitzer\\.Editor$", { float = true, center = true, pin = true, opacity = "1.0 override 1.0 override" })
-- --- blitzer end ---
