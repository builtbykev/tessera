# Tessera for KDE Plasma 6 (Wayland)

Native KWin 6 tiling script implementing the exact same Master-Stack + Dwindle layout logic as Tessera on Windows.

- Zero root privileges, zero network ports, zero shell execution, zero global keylogger hooks.
- Uses KDE's native `registerShortcut`, so shortcuts never bypass Wayland security and can be remapped in *System Settings → Shortcuts → KWin*.

## Install

Install directly from the [KDE Store](https://store.kde.org/p/2385378/) (*System Settings → Window Management → KWin Scripts → Get New...* → **Tessera**).

Or download `tessera-kwin.kwinscript` from [Releases](https://github.com/builtbykev/tessera/releases), then install it:

```bash
kpackagetool6 -t KWin/Script -i tessera-kwin.kwinscript
```

To upgrade an existing installation:

```bash
kpackagetool6 -t KWin/Script -u tessera-kwin.kwinscript
```

Enable **Tessera** under *System Settings → Window Management → KWin Scripts* (click the gear icon to customize gaps, master ratio, resize step, and ignored window classes).
