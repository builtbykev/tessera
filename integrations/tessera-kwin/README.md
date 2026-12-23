# Tessera for KDE Plasma 6 (Wayland & X11)

Native KWin 6 tiling script implementing the exact same Master-Stack + Dwindle layout logic as Tessera on Windows.

- Zero root privileges, zero network ports, zero shell execution, zero global keylogger hooks.
- Uses KDE's native `registerShortcut`, so shortcuts never bypass Wayland security and can be remapped in *System Settings → Shortcuts → KWin*.

## Install

Download `tessera-kwin.kwinscript` from [Releases](https://github.com/builtbykev/tessera/releases), then install it:

```bash
kpackagetool6 -t KWin/Script -i tessera-kwin.kwinscript
```

To upgrade an existing installation:

```bash
kpackagetool6 -t KWin/Script -u tessera-kwin.kwinscript
```

Enable **Tessera** under *System Settings → Window Management → KWin Scripts* (click the gear icon to customize gaps, master ratio, resize step, and ignored window classes).
