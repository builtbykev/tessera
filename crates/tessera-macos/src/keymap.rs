//! Pure-Rust translation from Tessera's platform-independent [`HotkeySpec`]
//! (Windows `VK_*` codes) to macOS Carbon virtual keycodes (`kVK_*`) and modifier masks.
//!
//! Zero unsafe code, zero OS dependencies, unit-tested on Linux, Windows, and macOS.

use tessera_config::{HotkeySpec, Modifiers, VirtualKey};

/// Carbon modifier mask bits from `Carbon/HIToolbox/Events.h`.
pub const CARBON_CMD_KEY: u32 = 1 << 8;
pub const CARBON_SHIFT_KEY: u32 = 1 << 9;
pub const CARBON_OPTION_KEY: u32 = 1 << 11;
pub const CARBON_CONTROL_KEY: u32 = 1 << 12;

/// Normalized hotkey ready for Carbon `RegisterEventHotKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MacHotkey {
    pub key_code: u32,
    pub modifiers: u32,
}

/// Converts platform-independent [`Modifiers`] to macOS Carbon modifier flags:
/// - `alt` -> Option (`optionKey`)
/// - `ctrl` -> Control (`controlKey`)
/// - `shift` -> Shift (`shiftKey`)
/// - `win` / `meta` / `super` -> Command (`cmdKey`)
pub const fn modifiers_to_carbon(m: Modifiers) -> u32 {
    let mut bits = 0u32;
    if m.alt {
        bits |= CARBON_OPTION_KEY;
    }
    if m.ctrl {
        bits |= CARBON_CONTROL_KEY;
    }
    if m.shift {
        bits |= CARBON_SHIFT_KEY;
    }
    if m.win {
        bits |= CARBON_CMD_KEY;
    }
    bits
}

/// Converts a Tessera [`VirtualKey`] (`VK_*`) into a macOS ANSI Carbon keycode (`kVK_ANSI_*`).
/// Returns `None` if the key has no mapped Carbon virtual keycode.
pub const fn virtual_key_to_carbon(vk: VirtualKey) -> Option<u32> {
    let code = match vk.0 {
        // Letters A-Z (US ANSI layout `kVK_ANSI_*`)
        0x41 => 0x00, // A
        0x42 => 0x0B, // B
        0x43 => 0x08, // C
        0x44 => 0x02, // D
        0x45 => 0x0E, // E
        0x46 => 0x03, // F
        0x47 => 0x05, // G
        0x48 => 0x04, // H
        0x49 => 0x22, // I
        0x4A => 0x26, // J
        0x4B => 0x28, // K
        0x4C => 0x25, // L
        0x4D => 0x2E, // M
        0x4E => 0x2D, // N
        0x4F => 0x1F, // O
        0x50 => 0x23, // P
        0x51 => 0x0C, // Q
        0x52 => 0x0F, // R
        0x53 => 0x01, // S
        0x54 => 0x11, // T
        0x55 => 0x20, // U
        0x56 => 0x09, // V
        0x57 => 0x0D, // W
        0x58 => 0x07, // X
        0x59 => 0x10, // Y
        0x5A => 0x06, // Z
        // Digits 0-9
        0x30 => 0x1D, // 0
        0x31 => 0x12, // 1
        0x32 => 0x13, // 2
        0x33 => 0x14, // 3
        0x34 => 0x15, // 4
        0x35 => 0x17, // 5
        0x36 => 0x16, // 6
        0x37 => 0x1A, // 7
        0x38 => 0x1C, // 8
        0x39 => 0x19, // 9
        // Control & navigation keys
        0x0D => 0x24, // Return
        0x09 => 0x30, // Tab
        0x20 => 0x31, // Space
        0x1B => 0x35, // Escape
        0x08 => 0x33, // Delete (Backspace)
        0x2E => 0x75, // Forward Delete
        0x24 => 0x73, // Home
        0x23 => 0x77, // End
        0x21 => 0x74, // Page Up
        0x22 => 0x79, // Page Down
        0x25 => 0x7B, // Left Arrow
        0x27 => 0x7C, // Right Arrow
        0x28 => 0x7D, // Down Arrow
        0x26 => 0x7E, // Up Arrow
        // Punctuation (`VK_OEM_*`)
        0xBD => 0x1B, // Minus
        0xBB => 0x18, // Equal / Plus
        0xDB => 0x21, // Left Bracket
        0xDD => 0x1E, // Right Bracket
        0xBA => 0x29, // Semicolon
        0xBC => 0x2B, // Comma
        0xBE => 0x2F, // Period
        0xBF => 0x2C, // Slash
        0xC0 => 0x32, // Grave
        // Function keys F1-F12
        0x70 => 0x7A, // F1
        0x71 => 0x78, // F2
        0x72 => 0x63, // F3
        0x73 => 0x76, // F4
        0x74 => 0x60, // F5
        0x75 => 0x61, // F6
        0x76 => 0x62, // F7
        0x77 => 0x64, // F8
        0x78 => 0x65, // F9
        0x79 => 0x6D, // F10
        0x7A => 0x67, // F11
        0x7B => 0x6F, // F12
        _ => return None,
    };
    Some(code)
}

/// Converts a full [`HotkeySpec`] to a [`MacHotkey`].
pub const fn to_mac_hotkey(spec: HotkeySpec) -> Option<MacHotkey> {
    let Some(key_code) = virtual_key_to_carbon(spec.key) else {
        return None;
    };
    Some(MacHotkey {
        key_code,
        modifiers: modifiers_to_carbon(spec.modifiers),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessera_config::hotkey::parse_hotkey;

    #[test]
    fn maps_default_vim_and_layout_hotkeys_to_carbon() {
        let h = parse_hotkey("alt+h").ok().and_then(to_mac_hotkey);
        assert_eq!(
            h,
            Some(MacHotkey {
                key_code: 0x04,
                modifiers: CARBON_OPTION_KEY,
            })
        );

        let move_ws = parse_hotkey("ctrl+win+2").ok().and_then(to_mac_hotkey);
        assert_eq!(
            move_ws,
            Some(MacHotkey {
                key_code: 0x13,
                modifiers: CARBON_CONTROL_KEY | CARBON_CMD_KEY,
            })
        );

        let shrink = parse_hotkey("alt+.").ok().and_then(to_mac_hotkey);
        assert_eq!(shrink.map(|k| k.key_code), Some(0x2F));

        let grow = parse_hotkey("alt+-").ok().and_then(to_mac_hotkey);
        assert_eq!(grow.map(|k| k.key_code), Some(0x1B));

        let ret = parse_hotkey("alt+shift+enter").ok().and_then(to_mac_hotkey);
        assert_eq!(
            ret,
            Some(MacHotkey {
                key_code: 0x24,
                modifiers: CARBON_OPTION_KEY | CARBON_SHIFT_KEY,
            })
        );
    }

    #[test]
    fn maps_every_letter_and_digit_uniquely() {
        let mut seen = std::collections::HashSet::new();
        for vk in (0x41u32..=0x5A).chain(0x30u32..=0x39) {
            let code = virtual_key_to_carbon(VirtualKey(vk));
            assert!(code.is_some(), "missing mapping for VK {vk:#x}");
            if let Some(c) = code {
                assert!(seen.insert(c), "duplicate Carbon keycode {c:#x}");
            }
        }
        assert_eq!(virtual_key_to_carbon(VirtualKey(0xFF)), None);
    }
}
