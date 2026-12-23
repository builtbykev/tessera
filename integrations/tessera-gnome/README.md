# Tessera for GNOME Shell 45+ (Fedora Workstation & Ubuntu)

Native GNOME Shell extension implementing the exact same Master-Stack + Dwindle layout logic as Tessera on Windows and KDE Plasma 6.

- Zero root privileges, zero network ports, zero shell execution, zero global keylogger hooks.
- Uses GNOME's native `Main.wm.addKeybinding` and Mutter `move_resize_frame`.

## Install

Download `tessera-gnome.shell-extension.zip` from [Releases](https://github.com/builtbykev/tessera/releases), then install it:

```bash
gnome-extensions install --force tessera-gnome.shell-extension.zip
```

Log out and back in (Wayland), then enable **Tessera** in the *Extensions* app (or run `gnome-extensions enable tessera@builtbykev`).
