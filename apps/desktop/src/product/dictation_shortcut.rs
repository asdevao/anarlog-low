use crate::platform::shortcut_capture::{accelerator, modifier_bits};
use gpui::Keystroke;

#[derive(Debug, PartialEq, Eq)]
pub enum Recorded {
    Cancel,
    Ignore,
    Shortcut(String),
}

pub fn record(keystroke: &Keystroke) -> Recorded {
    let key = keystroke.key.as_str();
    if matches!(key, "escape" | "tab") {
        return Recorded::Cancel;
    }
    let Some(code) = code(key) else {
        return Recorded::Ignore;
    };
    let modifiers = &keystroke.modifiers;
    Recorded::Shortcut(accelerator(
        modifier_bits(
            modifiers.control,
            modifiers.alt,
            modifiers.shift,
            modifiers.platform,
        ),
        &code,
    ))
}

fn code(key: &str) -> Option<String> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphabetic() {
            return Some(format!("Key{}", c.to_ascii_uppercase()));
        }
        if c.is_ascii_digit() {
            return Some(format!("Digit{c}"));
        }
        let named = match c {
            '-' => "Minus",
            '=' => "Equal",
            '[' => "BracketLeft",
            ']' => "BracketRight",
            '\\' => "Backslash",
            ';' => "Semicolon",
            '\'' => "Quote",
            ',' => "Comma",
            '.' => "Period",
            '/' => "Slash",
            '`' => "Backquote",
            _ => return None,
        };
        return Some(named.into());
    }
    if let Some(number) = key.strip_prefix('f')
        && number.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n))
    {
        return Some(format!("F{number}"));
    }
    let named = match key {
        "space" => "Space",
        "enter" => "Enter",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "insert" => "Insert",
        _ => return None,
    };
    Some(named.into())
}

pub fn labels(shortcut: &str) -> Vec<String> {
    if shortcut.trim().is_empty() {
        return Vec::new();
    }
    let mac = cfg!(target_os = "macos");
    shortcut
        .split('+')
        .map(|key| {
            match key {
                "Control" => {
                    if mac {
                        "⌃"
                    } else {
                        "Ctrl"
                    }
                }
                "Alt" => {
                    if mac {
                        "⌥"
                    } else {
                        "Alt"
                    }
                }
                "Shift" => {
                    if mac {
                        "⇧"
                    } else {
                        "Shift"
                    }
                }
                "Super" | "Meta" => {
                    if mac {
                        "⌘"
                    } else {
                        "Super"
                    }
                }
                "CommandOrControl" => {
                    if mac {
                        "⌘"
                    } else {
                        "Ctrl"
                    }
                }
                "Fn" => crate::i18n::t_static(crate::i18n::active_locale(), "Fn / Globe"),
                "RightCommand" => {
                    crate::i18n::t_static(crate::i18n::active_locale(), "Right Command")
                }
                "LeftCtrl" => crate::i18n::t_static(crate::i18n::active_locale(), "Left Ctrl"),
                "RightCtrl" => crate::i18n::t_static(crate::i18n::active_locale(), "Right Ctrl"),
                "LeftAlt" => crate::i18n::t_static(crate::i18n::active_locale(), "Left Alt"),
                "RightAlt" => crate::i18n::t_static(crate::i18n::active_locale(), "Right Alt"),
                "LeftShift" => crate::i18n::t_static(crate::i18n::active_locale(), "Left Shift"),
                "RightShift" => crate::i18n::t_static(crate::i18n::active_locale(), "Right Shift"),
                "LeftWin" => crate::i18n::t_static(crate::i18n::active_locale(), "Left Win"),
                "RightWin" => crate::i18n::t_static(crate::i18n::active_locale(), "Right Win"),
                "ArrowLeft" => "←",
                "ArrowRight" => "→",
                "ArrowUp" => "↑",
                "ArrowDown" => "↓",
                key => {
                    return key
                        .strip_prefix("Key")
                        .or_else(|| key.strip_prefix("Digit"))
                        .unwrap_or(key)
                        .to_owned();
                }
            }
            .to_owned()
        })
        .collect()
}

pub fn portal_labels(trigger: &str) -> Vec<String> {
    let trimmed = trigger.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let format_token = |token: &str| match token.trim() {
        "CTRL" | "Ctrl" | "Control" | "Primary" => "Ctrl".to_owned(),
        "ALT" | "Alt" => "Alt".to_owned(),
        "SHIFT" | "Shift" => "Shift".to_owned(),
        "LOGO" | "Super" | "SUPER" | "Meta" | "META" => "Super".to_owned(),
        "space" => "Space".to_owned(),
        other => other.to_owned(),
    };
    if trimmed.starts_with('<') {
        let mut parts = Vec::new();
        let mut rest = trimmed;
        while let Some(after_open) = rest.strip_prefix('<') {
            let Some((modifier, tail)) = after_open.split_once('>') else {
                break;
            };
            if !modifier.is_empty() {
                parts.push(format_token(modifier));
            }
            rest = tail;
        }
        if !rest.trim().is_empty() {
            parts.push(format_token(rest));
        }
        if !parts.is_empty() {
            return parts;
        }
    }
    if trimmed == "+" {
        return vec!["+".to_owned()];
    }
    let mut parts = Vec::new();
    let mut rest = trimmed;
    while let Some((head, tail)) = rest.split_once('+') {
        let token = head.trim();
        if !token.is_empty() {
            parts.push(format_token(token));
        }
        rest = tail.trim_start();
        if rest == "+" {
            parts.push("+".to_owned());
            return parts;
        }
    }
    let last = rest.trim();
    if !last.is_empty() {
        parts.push(format_token(last));
    }
    if parts.is_empty() {
        vec![trimmed.to_owned()]
    } else {
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(text: &'static str) -> Recorded {
        record(&Keystroke::parse(text).unwrap())
    }

    #[test]
    fn recorded_keys_use_dom_codes_and_validate_like_shipping() {
        assert_eq!(
            press("ctrl-alt-d"),
            Recorded::Shortcut("Control+Alt+KeyD".into())
        );
        assert_eq!(
            press("cmd-shift-space"),
            Recorded::Shortcut("Shift+Super+Space".into())
        );
        assert_eq!(press("escape"), Recorded::Cancel);
        assert_eq!(press("ctrl-escape"), Recorded::Cancel);
        let Recorded::Shortcut(plain) = press("d") else {
            panic!("a letter records");
        };
        assert!(crate::dictation::shortcut::validate(&plain).is_err());
        assert!(crate::dictation::shortcut::validate("Control+Alt+KeyD").is_ok());
        assert!(crate::dictation::shortcut::validate("Shift+Super+Space").is_ok());
        assert!(crate::dictation::shortcut::validate("not-a-shortcut").is_err());
        assert_eq!(labels("Control+Alt+KeyD")[2], "D");
        assert!(labels("").is_empty());
        assert_eq!(
            labels("CommandOrControl+Shift+KeyR"),
            if cfg!(target_os = "macos") {
                vec!["⌘", "⇧", "R"]
            } else {
                vec!["Ctrl", "Shift", "R"]
            }
        );
        assert_eq!(portal_labels("Meta+Shift+D"), vec!["Super", "Shift", "D"]);
        assert_eq!(
            portal_labels("<Control><Alt>space"),
            vec!["Ctrl", "Alt", "Space"]
        );
    }

    #[test]
    fn hook_capture_and_window_capture_agree() {
        use crate::platform::shortcut_capture::{ChordCapture, HookEvent};

        fn hook_chord(vks: &[u16]) -> Option<String> {
            // 听写快捷键走泛指修饰键模式，与窗口路径的旧字符串一致。
            let mut machine = ChordCapture::new(true, false);
            for vk in vks {
                assert_eq!(
                    machine.event(HookEvent {
                        down: true,
                        vk: *vk,
                        extended: false,
                        scan: 0,
                    }),
                    crate::platform::shortcut_capture::CaptureTransition::None
                );
            }
            match machine.event(HookEvent {
                down: false,
                vk: vks[vks.len() - 1],
                extended: false,
                scan: 0,
            }) {
                crate::platform::shortcut_capture::CaptureTransition::Submit(shortcut) => {
                    Some(shortcut)
                }
                _ => None,
            }
        }

        for (keystroke, vks) in [
            ("r", vec![0x52u16]),
            ("ctrl-r", vec![0x11, 0x52]),
            ("ctrl-alt-r", vec![0x11, 0x12, 0x52]),
            ("ctrl-alt-shift-r", vec![0x11, 0x12, 0x10, 0x52]),
            ("ctrl-f5", vec![0x11, 0x74]),
            ("ctrl-alt-k", vec![0x11, 0x12, 0x4B]),
        ] {
            let Recorded::Shortcut(from_window) = press(keystroke) else {
                panic!("{keystroke} records over the window path");
            };
            let Some(from_hook) = hook_chord(&vks) else {
                panic!("{keystroke} submits over the hook path");
            };
            assert_eq!(from_window, from_hook, "mismatch for {keystroke}");
        }
    }

    #[test]
    fn portal_labels_preserve_literal_plus_key() {
        assert_eq!(portal_labels("Ctrl++"), vec!["Ctrl", "+"]);
        assert_eq!(portal_labels("Ctrl + +"), vec!["Ctrl", "+"]);
        assert_eq!(portal_labels("+"), vec!["+"]);
        assert_eq!(
            portal_labels("Ctrl+Alt+Space"),
            vec!["Ctrl", "Alt", "Space"]
        );
    }
}
