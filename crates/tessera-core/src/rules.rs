use crate::types::WindowInfo;

/// Match criteria for a window rule. All specified fields must match (logical AND).
/// Matching is case-insensitive and supports `*` (any sequence) and `?` (single char) wildcards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleMatch {
    pub process: Option<String>,
    pub class: Option<String>,
    pub title: Option<String>,
}

impl RuleMatch {
    /// Returns `true` if at least one field is configured and all configured fields match `info`.
    pub fn matches(&self, info: &WindowInfo) -> bool {
        if self.process.is_none() && self.class.is_none() && self.title.is_none() {
            return false;
        }
        if let Some(pat) = &self.process {
            if !glob_match(pat, &info.process) {
                return false;
            }
        }
        if let Some(pat) = &self.class {
            if !glob_match(pat, &info.class) {
                return false;
            }
        }
        if let Some(pat) = &self.title {
            if !glob_match(pat, &info.title) {
                return false;
            }
        }
        true
    }
}

/// Action executed when a [`WindowRule`] matches a newly discovered window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAction {
    /// Completely ignore the window (never tile, hide, or move it).
    Ignore,
    /// Track the window on a workspace as floating (not tiled).
    Float,
    /// Assign the window to a specific workspace by name.
    AssignWorkspace(String),
}

/// A single declarative window rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRule {
    pub matcher: RuleMatch,
    pub action: RuleAction,
}

/// Iterative, ReDoS-safe, case-insensitive wildcard matcher supporting `*` and `?`.
///
/// Runs in guaranteed O(n * m) worst-case time with zero recursion.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();

    let (mut pat_idx, mut text_idx) = (0usize, 0usize);
    let mut star_pat_idx: Option<usize> = None;
    let mut star_text_idx: usize = 0;

    while text_idx < t.len() {
        if pat_idx < p.len() && (p[pat_idx] == '?' || p[pat_idx] == t[text_idx]) {
            pat_idx += 1;
            text_idx += 1;
        } else if pat_idx < p.len() && p[pat_idx] == '*' {
            star_pat_idx = Some(pat_idx);
            star_text_idx = text_idx;
            pat_idx += 1;
        } else if let Some(sp) = star_pat_idx {
            pat_idx = sp + 1;
            star_text_idx += 1;
            text_idx = star_text_idx;
        } else {
            return false;
        }
    }

    while pat_idx < p.len() && p[pat_idx] == '*' {
        pat_idx += 1;
    }

    pat_idx == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{MonitorId, WindowId};

    fn sample_window() -> WindowInfo {
        WindowInfo {
            id: WindowId(10),
            process: "Code.exe".to_owned(),
            class: "Chrome_WidgetWin_1".to_owned(),
            title: "main.rs - tessera - Visual Studio Code".to_owned(),
            monitor: MonitorId(1),
            floating_hint: false,
        }
    }

    #[test]
    fn glob_exact_and_case_insensitive() {
        assert!(glob_match("code.exe", "Code.exe"));
        assert!(glob_match("CODE.EXE", "code.exe"));
        assert!(!glob_match("notepad.exe", "Code.exe"));
    }

    #[test]
    fn glob_wildcards_star_and_question() {
        assert!(glob_match(
            "*Visual Studio Code",
            "main.rs - Visual Studio Code"
        ));
        assert!(glob_match("Chrome_*_?", "Chrome_WidgetWin_1"));
        assert!(!glob_match("Chrome_*_?", "Chrome_WidgetWin_12"));
        assert!(glob_match("*", ""));
        assert!(glob_match("***", "anything"));
    }

    #[test]
    fn glob_adversarial_stars_completes_instantly() {
        let pattern = "*a*a*a*a*a*a*a*a*b";
        let text = "a".repeat(200);
        assert!(!glob_match(pattern, &text));
    }

    #[test]
    fn empty_rule_never_matches() {
        let rule = RuleMatch {
            process: None,
            class: None,
            title: None,
        };
        assert!(!rule.matches(&sample_window()));
    }

    #[test]
    fn multi_field_rule_requires_all_fields() {
        let ok = RuleMatch {
            process: Some("code.exe".to_owned()),
            class: None,
            title: Some("*tessera*".to_owned()),
        };
        assert!(ok.matches(&sample_window()));

        let fail = RuleMatch {
            process: Some("code.exe".to_owned()),
            class: None,
            title: Some("*other*".to_owned()),
        };
        assert!(!fail.matches(&sample_window()));
    }
}
