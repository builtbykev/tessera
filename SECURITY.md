# Security Policy

## Security Design Principles

Tessera is engineered from the ground up with a strict security-first architecture:

1. **No Global Keyboard Hooks (`WH_KEYBOARD_LL`)**:
   Tessera uses Windows' native `RegisterHotKey` API exclusively. Regular keystrokes (passwords, messages, gaming input) never pass through Tessera, eliminating keylogger-like behavior, AV false positives, and system-wide input freezes.
2. **Zero Network & Zero IPC Attack Surface**:
   Tessera opens no TCP, UDP, HTTP, or WebSocket ports and exposes no remote control sockets. It runs 100% locally and offline.
3. **Passive Configuration (No Arbitrary Command Execution)**:
   `config.yaml` is strictly declarative (`#[serde(deny_unknown_fields)]`, bounded to 64 KiB max size) and cannot execute shell commands or launch external binaries. Sharing or importing a `config.yaml` cannot cause remote code execution.
4. **Least Privilege & UIPI Compliance**:
   Tessera runs strictly as a standard unprivileged user—never requiring Administrator privileges, DLL injection, or undocumented COM interfaces. Elevated windows are gracefully detected and left untouched.
5. **Memory Safety & Minimal `unsafe`**:
   - `tessera-core` and `tessera-config` enforce `#![forbid(unsafe_code)]`.
   - All Win32 FFI calls are isolated in `tessera-win32`, require explicit `// SAFETY:` justifications, and use RAII (`Drop`) guards for resource cleanup.
   - Integer overflow checks remain enabled in release builds (`overflow-checks = true`).
6. **Crash-Safe Window Recovery**:
   Hidden workspace windows are tracked in an atomic local recovery journal (`state.json`). A custom panic hook, shutdown handlers (`WM_ENDSESSION`, `Ctrl+C`), startup recovery, and `tessera restore` ensure no window is ever permanently lost.

## Reporting a Vulnerability

If you discover a security issue or a crash that could lose user windows:

- Please **do not** open a public issue with exploit details.
- Report it privately via GitHub Security Advisories on this repository.
- Include reproduction steps, Windows version, and Tessera version (`tessera --version`).
