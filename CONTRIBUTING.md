# Contributing & Scope Policy

Thank you for your interest in **Tessera**!

## Maintainer-Curated Development Model

To guarantee strict security auditing, minimal `unsafe` code, and zero bloat:

- **Issues (Bugs & Feature Ideas) are very welcome!** Use our structured [Bug Report](https://github.com/builtbykev/tessera/issues/new?template=bug_report.yml) or [Feature Idea](https://github.com/builtbykev/tessera/issues/new?template=feature_idea.yml) forms.
- **External Pull Requests are not accepted.** All code changes, reviews, and commits are written, verified, and committed directly by the project maintainer (`@builtbykev`). If you have a great idea or bug reproduction, please open an issue rather than a PR so your effort isn't wasted.
- **Security vulnerabilities** must be reported privately via [GitHub Security Advisories](https://github.com/builtbykev/tessera/security/advisories/new) (see [SECURITY.md](SECURITY.md)).

---

## Core Design Principles & Explicit Non-Goals

Every bug fix and feature idea is evaluated strictly against these rules:

### Must Preserve
1. **Zero `unsafe` in core & config:** `tessera-core` and `tessera-config` enforce `#![forbid(unsafe_code)]`.
2. **Native `RegisterHotKey` only:** No global `WH_KEYBOARD_LL` keyboard hooks.
3. **100% Offline / Zero Ports:** No WebSocket, HTTP, TCP, UDP, or IPC servers.
4. **Passive YAML Config:** Strict `deny_unknown_fields`, 64 KiB cap, zero `shell-exec` or external program launching.
5. **Least Privilege:** Standard unprivileged user execution; UIPI-safe handling of elevated windows.
6. **Crash-Safe Recovery:** Never leave user windows permanently hidden or lost.
7. **Full Test Coverage:** Every accepted behavior or bug fix must include automated unit tests and pass `cargo clippy --workspace --all-targets -- -D warnings` on both Linux and `x86_64-pc-windows-msvc`.

### Explicit Non-Goals (Out of Scope)
- Built-in status bars, widgets, WebViews, or GUI settings editors.
- Shell command execution or app launchers inside `config.yaml`.
- Plugin or scripting runtimes (Lua, JS, WASM).
- Window border/titlebar injection or animation engines.
- Telemetry or background auto-updaters.
