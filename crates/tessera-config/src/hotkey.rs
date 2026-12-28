use thiserror::Error;

/// Bitmask-style modifier set compatible with Win32 `RegisterHotKey`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub win: bool,
}

impl Modifiers {
    pub const fn is_empty(self) -> bool {
        !self.alt && !self.ctrl && !self.shift && !self.win
    }

    /// Converts modifiers to Win32 `MOD_*` flags (`MOD_NOREPEAT` is added by the platform layer).
    pub const fn to_win32_bits(self) -> u32 {
        let mut bits = 0u32;
        if self.alt {
            bits |= 0x0001; // MOD_ALT
        }
        if self.ctrl {
            bits |= 0x0002; // MOD_CONTROL
        }
        if self.shift {
            bits |= 0x0004; // MOD_SHIFT
        }
        if self.win {
            bits |= 0x0008; // MOD_WIN
        }
        bits
    }
}

/// Platform-independent key mapping directly to standard Win32 virtual-key (`VK_*`) codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VirtualKey(pub u32);

/// Parsed, normalized hotkey specification ready for `RegisterHotKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeySpec {
    pub modifiers: Modifiers,
    pub key: VirtualKey,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum HotkeyParseError {
    #[error("hotkey string cannot be empty")]
    Empty,
    #[error("hotkey `{0}` must include at least one modifier (alt, ctrl, shift, win)")]
    MissingModifier(String),
    #[error("hotkey `{0}` is missing a main key")]
    MissingKey(String),
    #[error("hotkey `{0}` contains multiple main keys")]
    MultipleKeys(String),
    #[error("unknown token `{token}` in hotkey `{raw}`")]
    UnknownToken { raw: String, token: String },
}

/// Parses a human-readable hotkey string such as `"alt+shift+1"` or `"ctrl+alt+h"`.
pub fn parse_hotkey(raw: &str) -> Result<HotkeySpec, HotkeyParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(HotkeyParseError::Empty);
    }

    let mut modifiers = Modifiers::default();
    let mut main_key: Option<VirtualKey> = None;

    // Split on '+' while preserving literal '+' if written as "plus" or exact trailing "mod++".
    let tokens: Vec<String> = split_hotkey_tokens(trimmed, raw)?;
    for token in tokens {
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "alt" => modifiers.alt = true,
            "ctrl" | "control" => modifiers.ctrl = true,
            "shift" => modifiers.shift = true,
            "win" | "super" | "meta" => modifiers.win = true,
            _ => {
                let vk = parse_key_code(&lower).ok_or_else(|| HotkeyParseError::UnknownToken {
                    raw: raw.to_owned(),
                    token,
                })?;
                if main_key.is_some() {
                    return Err(HotkeyParseError::MultipleKeys(raw.to_owned()));
                }
                main_key = Some(vk);
            }
        }
    }

    if modifiers.is_empty() {
        return Err(HotkeyParseError::MissingModifier(raw.to_owned()));
    }
    let Some(key) = main_key else {
        return Err(HotkeyParseError::MissingKey(raw.to_owned()));
    };

    Ok(HotkeySpec { modifiers, key })
}

fn split_hotkey_tokens(trimmed: &str, raw: &str) -> Result<Vec<String>, HotkeyParseError> {
    let mut out = Vec::new();
    let mut chars = trimmed.char_indices().peekable();
    let mut start = 0;
    while let Some((idx, ch)) = chars.next() {
        if ch == '+' {
            let seg = trimmed[start..idx].trim();
            if !seg.is_empty() {
                out.push(seg.to_owned());
            } else if chars.peek().is_none() && !out.is_empty() {
                // Supports exactly trailing "mod++" as Mod + Plus.
                out.push("+".to_owned());
            } else {
                return Err(HotkeyParseError::UnknownToken {
                    raw: raw.to_owned(),
                    token: "+".to_owned(),
                });
            }
            start = idx + 1;
        }
    }
    let tail = trimmed[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_owned());
    }
    Ok(out)
}

fn parse_key_code(key: &str) -> Option<VirtualKey> {
    // Single ASCII letter A-Z -> 0x41..=0x5A
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Some(VirtualKey(u32::from(b.to_ascii_uppercase())));
        }
        if b.is_ascii_digit() {
            return Some(VirtualKey(u32::from(b)));
        }
    }

    let code = match key {
        "enter" | "return" => 0x0D,                      // VK_RETURN
        "tab" => 0x09,                                   // VK_TAB
        "space" => 0x20,                                 // VK_SPACE
        "escape" | "esc" => 0x1B,                        // VK_ESCAPE
        "backspace" => 0x08,                             // VK_BACK
        "delete" | "del" => 0x2E,                        // VK_DELETE
        "home" => 0x24,                                  // VK_HOME
        "end" => 0x23,                                   // VK_END
        "pageup" | "pgup" => 0x21,                       // VK_PRIOR
        "pagedown" | "pgdn" => 0x22,                     // VK_NEXT
        "left" => 0x25,                                  // VK_LEFT
        "up" => 0x26,                                    // VK_UP
        "right" => 0x27,                                 // VK_RIGHT
        "down" => 0x28,                                  // VK_DOWN
        "-" | "minus" => 0xBD,                           // VK_OEM_MINUS
        "=" | "+" | "plus" | "equal" | "equals" => 0xBB, // VK_OEM_PLUS
        "[" | "lbracket" => 0xDB,                        // VK_OEM_4
        "]" | "rbracket" => 0xDD,                        // VK_OEM_6
        ";" | "semicolon" => 0xBA,                       // VK_OEM_1
        "," | "comma" => 0xBC,                           // VK_OEM_COMMA
        "." | "period" => 0xBE,                          // VK_OEM_PERIOD
        "/" | "slash" => 0xBF,                           // VK_OEM_2
        "`" | "backtick" | "grave" => 0xC0,              // VK_OEM_3
        "f1" => 0x70,
        "f2" => 0x71,
        "f3" => 0x72,
        "f4" => 0x73,
        "f5" => 0x74,
        "f6" => 0x75,
        "f7" => 0x76,
        "f8" => 0x77,
        "f9" => 0x78,
        "f10" => 0x79,
        "f11" => 0x7A,
        "f12" => 0x7B,
        _ => return None,
    };

    Some(VirtualKey(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_combinations_case_insensitively() {
        let hk = parse_hotkey("Alt+Shift+1").ok();
        assert_eq!(
            hk,
            Some(HotkeySpec {
                modifiers: Modifiers {
                    alt: true,
                    ctrl: false,
                    shift: true,
                    win: false,
                },
                key: VirtualKey(u32::from(b'1')),
            })
        );

        let hk2 = parse_hotkey("CTRL + ALT + H").ok();
        assert_eq!(
            hk2,
            Some(HotkeySpec {
                modifiers: Modifiers {
                    alt: true,
                    ctrl: true,
                    shift: false,
                    win: false,
                },
                key: VirtualKey(u32::from(b'H')),
            })
        );

        assert_eq!(
            parse_hotkey("alt+enter").map(|h| h.key),
            Ok(VirtualKey(0x0D))
        );
        assert_eq!(parse_hotkey("alt+-").map(|h| h.key), Ok(VirtualKey(0xBD)));
        assert_eq!(parse_hotkey("alt+=").map(|h| h.key), Ok(VirtualKey(0xBB)));
        assert_eq!(parse_hotkey("alt+.").map(|h| h.key), Ok(VirtualKey(0xBE)));
        assert_eq!(parse_hotkey("alt+-").map(|h| h.key), Ok(VirtualKey(0xBD)));
        assert_eq!(
            parse_hotkey("ctrl+win+2").ok(),
            Some(HotkeySpec {
                modifiers: Modifiers {
                    alt: false,
                    ctrl: true,
                    shift: false,
                    win: true,
                },
                key: VirtualKey(u32::from(b'2')),
            })
        );
        assert_eq!(parse_hotkey("alt++").map(|h| h.key), Ok(VirtualKey(0xBB)));
    }

    #[test]
    fn rejects_unmodified_keys_and_invalid_tokens() {
        assert!(matches!(
            parse_hotkey("h"),
            Err(HotkeyParseError::MissingModifier(_))
        ));
        assert!(matches!(
            parse_hotkey("alt+"),
            Err(HotkeyParseError::MissingKey(_))
        ));
        assert!(matches!(
            parse_hotkey("alt+h+j"),
            Err(HotkeyParseError::MultipleKeys(_))
        ));
        assert!(matches!(
            parse_hotkey("alt+foobar"),
            Err(HotkeyParseError::UnknownToken { .. })
        ));
        assert_eq!(parse_hotkey("   "), Err(HotkeyParseError::Empty));
    }
}
