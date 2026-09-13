# blitzer — omarchy-menu extension (sourced by omarchy-menu from
# ~/.config/omarchy/extensions/menu.sh). Overrides the Capture submenu so the
# menu entries drive blitzer. Everything else in omarchy-menu is untouched.

show_capture_menu() {
  case $(menu "Capture" "  Screenshot\n  Screenshot of a window\n  Screenshot of the display\n  Screenrecord\n󰴑  Text Extraction\n  Pin last capture\n  Edit last capture\n  History\n󰃉  Color") in
  *"Screenshot of a window") blitzer capture --compat windows ;;
  *"Screenshot of the display") blitzer capture --compat fullscreen ;;
  *Screenshot*) blitzer capture --compat smart ;;
  *Screenrecord*) show_screenrecord_menu ;;
  *Text*) blitzer ocr region --copy ;;
  *Pin*) blitzer pin ;;
  *Edit*) blitzer edit ;;
  *History*) blitzer history --gui ;;
  *Color*) pkill hyprpicker || hyprpicker -a ;;
  *) back_to show_trigger_menu ;;
  esac
}

show_screenrecord_menu() {
  blitzer record --compat --stop-recording && exit 0

  case $(menu "Screenrecord" "  With no audio\n  With desktop audio\n  With desktop + microphone audio\n  With desktop + microphone audio + webcam\n  GIF (no audio)\n  Pause / resume") in
  *"With no audio") blitzer record --compat ;;
  *"With desktop audio") blitzer record --compat --with-desktop-audio ;;
  *"With desktop + microphone audio") blitzer record --compat --with-desktop-audio --with-microphone-audio ;;
  *"With desktop + microphone audio + webcam")
    local device=$(show_webcam_select_menu) || {
      back_to show_capture_menu
      return
    }
    blitzer record --compat --with-desktop-audio --with-microphone-audio --with-webcam --webcam-device="$device"
    ;;
  *GIF*) blitzer record start region --gif ;;
  *Pause*) blitzer record pause ;;
  *) back_to show_capture_menu ;;
  esac
}
