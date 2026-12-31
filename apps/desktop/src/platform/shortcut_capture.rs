//! Shortcut capture for Windows.
//!
//! The normal capture path listens for GPUI `key_down` events on a focused
//! element. When another app has registered a combination with
//! `RegisterHotKey`, Windows swallows the "down" message for the focused
//! window, so the normal path records nothing. A `WH_KEYBOARD_LL` hook still
//! observes every event, so during capture we install one on a dedicated
//! thread and run the same chord state machine on the main thread.

// Only Windows wires this module into the capture path; the shared chord
// state machine is kept compiled everywhere so the unit tests match.
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::collections::BTreeSet;

pub(crate) const MOD_CONTROL: u8 = 0b0001;
pub(crate) const MOD_ALT: u8 = 0b0010;
pub(crate) const MOD_SHIFT: u8 = 0b0100;
pub(crate) const MOD_SUPER: u8 = 0b1000;

/// 家族位 → 泛指名称（"Control"/"Alt"/"Shift"/"Super"）。
fn family_name(family: u8) -> &'static str {
    match family {
        MOD_CONTROL => "Control",
        MOD_ALT => "Alt",
        MOD_SHIFT => "Shift",
        _ => "Super",
    }
}

/// 写入菜单屏蔽键 `KEYBDINPUT::dwExtraInfo` 的标记，钩子据此忽略自己
/// 注入的屏蔽键事件（与 VoiceDictation 的 "VDMK" 标记同义）。
#[cfg(target_os = "windows")]
pub(crate) const MENU_MASK_EXTRA_INFO: usize = 0x5644_4D4B;

/// 注入一次菜单屏蔽键（未分配的虚拟键 0xE8 的按下与松开）。在 Alt 仍
/// 按住期间注入，`DefWindowProc` 就会在松开 Alt 时取消菜单栏激活
/// （SC_KEYMENU），且不影响 Alt+Tab、Alt+F4 或应用快捷键。Windows 专属。
#[cfg(target_os = "windows")]
pub(crate) fn inject_menu_mask_key() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    };

    let mask = KEYBDINPUT {
        wVk: VIRTUAL_KEY(0xE8),
        wScan: 0,
        dwFlags: Default::default(),
        time: 0,
        dwExtraInfo: MENU_MASK_EXTRA_INFO,
    };
    let release = KEYBDINPUT {
        dwFlags: KEYEVENTF_KEYUP,
        ..mask
    };
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: mask },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: release },
        },
    ];
    // 注入被目标会话拒绝时只影响菜单屏蔽，不影响触发本身。
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

const LETTERS: [&str; 26] = [
    "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL",
    "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX",
    "KeyY", "KeyZ",
];
const DIGITS: [&str; 10] = [
    "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8",
    "Digit9",
];
const FUNCTION_KEYS: [&str; 24] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
    "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
];

/// A raw keyboard event observed by the low-level hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HookEvent {
    pub(crate) down: bool,
    pub(crate) vk: u16,
    pub(crate) extended: bool,
    pub(crate) scan: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CaptureTransition {
    None,
    Cancel,
    Submit(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureKind {
    Modifier(u8),
    Cancel,
    Key(&'static str),
    Ignored,
}

const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_LMENU: u16 = 0xA4;
const VK_RMENU: u16 = 0xA5;
const VK_ESCAPE: u16 = 0x1B;
const VK_TAB: u16 = 0x09;

fn key_kind(vk: u16) -> CaptureKind {
    match vk {
        0x08 => CaptureKind::Key("Backspace"),
        VK_TAB => CaptureKind::Cancel,
        0x0D => CaptureKind::Key("Enter"),
        0x13 => CaptureKind::Key("Pause"),
        0x14 => CaptureKind::Key("CapsLock"),
        VK_ESCAPE => CaptureKind::Cancel,
        0x20 => CaptureKind::Key("Space"),
        0x21 => CaptureKind::Key("PageUp"),
        0x22 => CaptureKind::Key("PageDown"),
        0x23 => CaptureKind::Key("End"),
        0x24 => CaptureKind::Key("Home"),
        0x25 => CaptureKind::Key("ArrowLeft"),
        0x26 => CaptureKind::Key("ArrowUp"),
        0x27 => CaptureKind::Key("ArrowRight"),
        0x28 => CaptureKind::Key("ArrowDown"),
        0x2C => CaptureKind::Key("PrintScreen"),
        0x2D => CaptureKind::Key("Insert"),
        0x2E => CaptureKind::Key("Delete"),
        0x30..=0x39 => CaptureKind::Key(DIGITS[(vk - 0x30) as usize]),
        0x41..=0x5A => CaptureKind::Key(LETTERS[(vk - 0x41) as usize]),
        0x10 | 0xA0 | 0xA1 => CaptureKind::Modifier(MOD_SHIFT),
        0x11 | 0xA2 | 0xA3 => CaptureKind::Modifier(MOD_CONTROL),
        VK_MENU | VK_LMENU | VK_RMENU => CaptureKind::Modifier(MOD_ALT),
        0x5B | 0x5C => CaptureKind::Modifier(MOD_SUPER),
        0x5D => CaptureKind::Key("ContextMenu"),
        0x6B => CaptureKind::Key("NumpadAdd"),
        0x6D => CaptureKind::Key("NumpadSubtract"),
        0x70..=0x87 => CaptureKind::Key(FUNCTION_KEYS[(vk - 0x70) as usize]),
        0x91 => CaptureKind::Key("ScrollLock"),
        0xBA => CaptureKind::Key("Semicolon"),
        0xBB => CaptureKind::Key("Equal"),
        0xBC => CaptureKind::Key("Comma"),
        0xBD => CaptureKind::Key("Minus"),
        0xBE => CaptureKind::Key("Period"),
        0xBF => CaptureKind::Key("Slash"),
        0xC0 => CaptureKind::Key("Backquote"),
        0xDB => CaptureKind::Key("BracketLeft"),
        0xDC => CaptureKind::Key("Backslash"),
        0xDD => CaptureKind::Key("BracketRight"),
        0xDE => CaptureKind::Key("Quote"),
        _ => CaptureKind::Ignored,
    }
}

/// Physical key slot: distinguishes left and right modifiers, which share a
/// virtual key code for shift (and use the extended flag for control/alt).
fn physical_slot(event: HookEvent) -> u32 {
    let side = match event.vk {
        VK_SHIFT => u32::from(event.scan == 0x36),
        VK_CONTROL | VK_MENU => u32::from(event.extended),
        0x5C | 0xA1 | 0xA3 | 0xA5 => 1,
        _ => 0,
    };
    event.vk as u32 | (side << 16)
}

fn live_modifiers(pressed: &BTreeSet<u32>) -> u8 {
    pressed
        .iter()
        .copied()
        .fold(0, |mods, slot| match key_kind((slot & 0xFFFF) as u16) {
            CaptureKind::Modifier(bit) => mods | bit,
            _ => mods,
        })
}

pub(crate) fn modifier_bits(control: bool, alt: bool, shift: bool, platform: bool) -> u8 {
    (u8::from(control) * MOD_CONTROL)
        | (u8::from(alt) * MOD_ALT)
        | (u8::from(shift) * MOD_SHIFT)
        | (u8::from(platform) * MOD_SUPER)
}

pub(crate) fn accelerator(mods: u8, key: &str) -> String {
    let mut parts = Vec::with_capacity(5);
    if mods & MOD_CONTROL != 0 {
        parts.push("Control");
    }
    if mods & MOD_ALT != 0 {
        parts.push("Alt");
    }
    if mods & MOD_SHIFT != 0 {
        parts.push("Shift");
    }
    if mods & MOD_SUPER != 0 {
        parts.push("Super");
    }
    parts.push(key);
    parts.join("+")
}

/// 绑定键的左右手性：钩子路径可以区分同一修饰键家族的左右两侧。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Handed {
    Left,
    Right,
}

/// 绑定串里的一个键：修饰键（泛指整个家族，或精确到左/右某一侧）或普通键。
/// 泛指写法沿用 "Control+KeyR"；精确写法如 "RightAlt"、"Control+RightShift+KeyR"。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum BindingKey {
    Modifier { family: u8, handed: Option<Handed> },
    Key(&'static str),
}

impl BindingKey {
    /// 归一化名：泛指修饰键用家族名，精确修饰键用带左右的名称，普通键原样。
    pub(crate) fn normalized_name(&self) -> String {
        match self {
            BindingKey::Modifier {
                family,
                handed: None,
            } => match family {
                x if *x == MOD_CONTROL => "Control".into(),
                x if *x == MOD_ALT => "Alt".into(),
                x if *x == MOD_SHIFT => "Shift".into(),
                _ => "Super".into(),
            },
            BindingKey::Modifier {
                family,
                handed: Some(side),
            } => {
                let family = match family {
                    x if *x == MOD_CONTROL => "Ctrl",
                    x if *x == MOD_ALT => "Alt",
                    x if *x == MOD_SHIFT => "Shift",
                    _ => "Win",
                };
                let side = match side {
                    Handed::Left => "Left",
                    Handed::Right => "Right",
                };
                format!("{side}{family}")
            }
            BindingKey::Key(name) => (*name).into(),
        }
    }
}

/// 解析绑定串（"Alt+KeyR"、"RightAlt"、"RightAlt+RightShift"、
/// "Control+RightShift+KeyR"……）。无法识别的记号返回 `None`。
pub(crate) fn parse_binding(accelerator: &str) -> Option<Vec<BindingKey>> {
    if accelerator.is_empty() {
        return None;
    }
    let mut keys = Vec::new();
    for token in accelerator.split('+') {
        let key = match token {
            "Control" | "Ctrl" | "CommandOrControl" => BindingKey::Modifier {
                family: MOD_CONTROL,
                handed: None,
            },
            "Alt" | "Option" => BindingKey::Modifier {
                family: MOD_ALT,
                handed: None,
            },
            "Shift" => BindingKey::Modifier {
                family: MOD_SHIFT,
                handed: None,
            },
            "Super" | "Meta" | "Win" => BindingKey::Modifier {
                family: MOD_SUPER,
                handed: None,
            },
            "LeftCtrl" => BindingKey::Modifier {
                family: MOD_CONTROL,
                handed: Some(Handed::Left),
            },
            "RightCtrl" => BindingKey::Modifier {
                family: MOD_CONTROL,
                handed: Some(Handed::Right),
            },
            "LeftAlt" => BindingKey::Modifier {
                family: MOD_ALT,
                handed: Some(Handed::Left),
            },
            "RightAlt" => BindingKey::Modifier {
                family: MOD_ALT,
                handed: Some(Handed::Right),
            },
            "LeftShift" => BindingKey::Modifier {
                family: MOD_SHIFT,
                handed: Some(Handed::Left),
            },
            "RightShift" => BindingKey::Modifier {
                family: MOD_SHIFT,
                handed: Some(Handed::Right),
            },
            "LeftWin" => BindingKey::Modifier {
                family: MOD_SUPER,
                handed: Some(Handed::Left),
            },
            "RightWin" => BindingKey::Modifier {
                family: MOD_SUPER,
                handed: Some(Handed::Right),
            },
            name => {
                if name_to_vk(name).is_some() {
                    BindingKey::Key(leak_name(name))
                } else {
                    return None;
                }
            }
        };
        keys.push(key);
    }
    Some(keys)
}

/// 把运行期字符串固定成 `'static str`：键名只来自本模块的静态表，
/// 未命中的名字在 `name_to_vk` 已被拒绝。
fn leak_name(name: &str) -> &'static str {
    /// 与 `name_to_vk` 的具名键一一对应的静态表。
    const NAMED: [&str; 33] = [
        "Backspace",
        "Tab",
        "Enter",
        "Pause",
        "Escape",
        "Space",
        "PageUp",
        "PageDown",
        "End",
        "Home",
        "ArrowLeft",
        "ArrowUp",
        "ArrowRight",
        "ArrowDown",
        "Insert",
        "Delete",
        "CapsLock",
        "PrintScreen",
        "ScrollLock",
        "ContextMenu",
        "NumpadAdd",
        "NumpadSubtract",
        "Semicolon",
        "Equal",
        "Comma",
        "Minus",
        "Period",
        "Slash",
        "Backquote",
        "BracketLeft",
        "Backslash",
        "BracketRight",
        "Quote",
    ];
    LETTERS
        .iter()
        .chain(DIGITS.iter())
        .chain(FUNCTION_KEYS.iter())
        .chain(NAMED.iter())
        .find(|candidate| **candidate == name)
        .copied()
        .unwrap_or("")
}

/// 键名到虚拟键码（`key_kind` 的反向表，含保留组合需要的 Tab/Escape）。
pub(crate) fn name_to_vk(name: &str) -> Option<u16> {
    if let Some(letter) = name.strip_prefix("Key")
        && let Some(letter) = letter.chars().next()
        && letter.is_ascii_uppercase()
        && name.len() == 4
    {
        return Some(letter as u16);
    }
    if let Some(digit) = name.strip_prefix("Digit")
        && let Ok(digit) = digit.parse::<u16>()
        && name.len() == 7
    {
        return Some(0x30 + digit);
    }
    if let Some(index) = name.strip_prefix('F')
        && let Ok(index) = index.parse::<u16>()
        && (1..=24).contains(&index)
    {
        return Some(0x6F + index);
    }
    Some(match name {
        "Backspace" => 0x08,
        "Tab" => 0x09,
        "Enter" => 0x0D,
        "Pause" => 0x13,
        "Escape" => 0x1B,
        "Space" => 0x20,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "End" => 0x23,
        "Home" => 0x24,
        "ArrowLeft" => 0x25,
        "ArrowUp" => 0x26,
        "ArrowRight" => 0x27,
        "ArrowDown" => 0x28,
        "Insert" => 0x2D,
        "Delete" => 0x2E,
        "CapsLock" => 0x14,
        "PrintScreen" => 0x2C,
        "ScrollLock" => 0x91,
        "ContextMenu" => 0x5D,
        "NumpadAdd" => 0x6B,
        "NumpadSubtract" => 0x6D,
        "Semicolon" => 0xBA,
        "Equal" => 0xBB,
        "Comma" => 0xBC,
        "Minus" => 0xBD,
        "Period" => 0xBE,
        "Slash" => 0xBF,
        "Backquote" => 0xC0,
        "BracketLeft" => 0xDB,
        "Backslash" => 0xDC,
        "BracketRight" => 0xDD,
        "Quote" => 0xDE,
        _ => return None,
    })
}

/// 物理槽位（vk + 左右侧）转绑定键名：修饰键始终输出带左右的精确名称，
/// 普通键输出键名；无法命名的槽位返回 `None`。
fn slot_binding_key(slot: u32) -> Option<BindingKey> {
    let vk = (slot & 0xFFFF) as u16;
    let right = (slot >> 16) & 1 == 1;
    let side = if right { Handed::Right } else { Handed::Left };
    match key_kind(vk) {
        CaptureKind::Modifier(family) => Some(BindingKey::Modifier {
            family,
            handed: Some(side),
        }),
        CaptureKind::Key(name) => Some(BindingKey::Key(name)),
        CaptureKind::Cancel | CaptureKind::Ignored => None,
    }
}

/// 录入峰值集合 → 绑定串。修饰键按家族顺序（Control、Alt、Shift、Win）
/// 排在前，普通键按槽位顺序排后；`handed` 为真时修饰键使用带左右的
/// 精确名称（录音快捷键，VoiceDictation 语义），为假时使用泛指家族名
/// （听写快捷键，兼容旧字符串）。
fn binding_string(peak: &BTreeSet<u32>, handed: bool) -> Option<String> {
    let mut parts = Vec::with_capacity(peak.len());
    for family in [MOD_CONTROL, MOD_ALT, MOD_SHIFT, MOD_SUPER] {
        for slot in peak {
            if let Some(BindingKey::Modifier {
                family: slot_family,
                ..
            }) = slot_binding_key(*slot)
                && slot_family == family
            {
                let name = if handed {
                    slot_binding_key(*slot)?.normalized_name()
                } else {
                    family_name(family).to_string()
                };
                parts.push(name);
            }
        }
    }
    for slot in peak {
        if let Some(BindingKey::Key(name)) = slot_binding_key(*slot) {
            parts.push(name.to_string());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("+"))
    }
}

/// VoiceDictation 式录入状态机：记录按下的键集合与峰值集合，第一次有
/// “按下的键”松开时提交峰值集合（单独一个修饰键也提交，例如只按右 Alt
/// → "RightAlt"）。Esc/Tab 取消；自动重复忽略。运行在主线程，钩子线程
/// 只转发分类好的事件。`handed_modifiers` 决定修饰键输出带左右的精确
/// 名称（录音快捷键）还是泛指家族名（听写快捷键，兼容旧字符串，且要求
/// 峰值集合里至少有一个非修饰键才提交）。
#[derive(Debug, Default)]
pub(crate) struct ChordCapture {
    tab_cancels: bool,
    handed_modifiers: bool,
    pressed: BTreeSet<u32>,
    peak: BTreeSet<u32>,
    finished: bool,
}

impl ChordCapture {
    pub(crate) fn new(tab_cancels: bool, handed_modifiers: bool) -> Self {
        Self {
            tab_cancels,
            handed_modifiers,
            ..Default::default()
        }
    }

    pub(crate) fn event(&mut self, event: HookEvent) -> CaptureTransition {
        if self.finished {
            return CaptureTransition::None;
        }
        if event.down {
            self.key_down(event)
        } else {
            self.key_up(event)
        }
    }

    fn key_down(&mut self, event: HookEvent) -> CaptureTransition {
        let slot = physical_slot(event);
        if self.pressed.contains(&slot) {
            // 自动重复：同一物理键已经按住。
            return CaptureTransition::None;
        }
        let kind = match key_kind(event.vk) {
            CaptureKind::Cancel if event.vk == VK_TAB && !self.tab_cancels => CaptureKind::Ignored,
            kind => kind,
        };
        match kind {
            CaptureKind::Cancel => {
                self.finished = true;
                CaptureTransition::Cancel
            }
            CaptureKind::Modifier(_) | CaptureKind::Key(_) => {
                self.pressed.insert(slot);
                self.peak.insert(slot);
                CaptureTransition::None
            }
            CaptureKind::Ignored => {
                // 无法命名的键完全跳过（VoiceDictation 语义）：不进入
                // pressed/peak，其松开也不触发提交。
                CaptureTransition::None
            }
        }
    }

    fn key_up(&mut self, event: HookEvent) -> CaptureTransition {
        if matches!(key_kind(event.vk), CaptureKind::Cancel) {
            // Esc/Tab 的“松开”从不提交；取消在“按下”时已经发生。
            return CaptureTransition::None;
        }
        if !self.pressed.remove(&physical_slot(event)) {
            return CaptureTransition::None;
        }
        if self.peak.is_empty() {
            return CaptureTransition::None;
        }
        if !self.handed_modifiers
            && !self
                .peak
                .iter()
                .any(|slot| matches!(slot_binding_key(*slot), Some(BindingKey::Key(_))))
        {
            // 泛指模式（听写）不接受纯修饰键组合：清掉峰值继续等待，
            // 与旧行为一致（用户必须按出含普通键的组合）。
            self.peak.clear();
            return CaptureTransition::None;
        }
        self.finished = true;
        match binding_string(&self.peak, self.handed_modifiers) {
            Some(binding) => CaptureTransition::Submit(binding),
            None => CaptureTransition::Cancel,
        }
    }

    /// 提交后继续录入（例如组合键被占用需要重试）：仍在按住的键重新
    /// 构成峰值集合的起点。
    #[cfg(test)]
    pub(crate) fn restart_after_submit(&mut self) {
        self.finished = false;
        self.peak = self.pressed.clone();
    }
}

/// 钩子路径的触发绑定：解析后的绑定键序列，可表达左右区分的修饰键与
/// 纯修饰键组合（这两类 RegisterHotKey 无法表达）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TriggerBinding {
    keys: Vec<BindingKey>,
}

impl TriggerBinding {
    /// 解析 "Control+Alt+KeyJ"、"RightAlt"、"RightAlt+RightShift" 这类绑定串。
    /// 无法映射到钩子键位覆盖时返回 `None`。
    pub(crate) fn parse(accelerator: &str) -> Option<Self> {
        parse_binding(accelerator).map(|keys| Self { keys })
    }

    /// 是否全部由修饰键组成（单独或纯修饰组合，例如 "RightAlt"）。
    fn all_modifiers(&self) -> bool {
        self.keys
            .iter()
            .all(|key| matches!(key, BindingKey::Modifier { .. }))
    }

    /// 是否包含 Alt 家族（含左右与泛指）。
    fn involves_alt(&self) -> bool {
        self.keys.iter().any(|key| {
            matches!(
                key,
                BindingKey::Modifier { family, .. } if *family == MOD_ALT
            )
        })
    }
}

/// 绑定串是否只能由钩子路径表达（含左右区分的修饰键，或纯修饰键组合）。
/// 这类绑定 RegisterHotKey 注册不了，也不存在“被其他程序注册占用”一说。
pub(crate) fn hook_only_binding(accelerator: &str) -> bool {
    match parse_binding(accelerator) {
        Some(keys) => {
            keys.iter().any(|key| {
                matches!(
                    key,
                    BindingKey::Modifier {
                        handed: Some(_),
                        ..
                    }
                )
            }) || keys
                .iter()
                .all(|key| matches!(key, BindingKey::Modifier { .. }))
        }
        None => false,
    }
}

/// 钩子事件序列对绑定键的处理结果。`InjectMenuMask` 表示需要在 Alt
/// 仍按住期间注入一次菜单屏蔽键（防止松开 Alt 激活前台窗口菜单栏）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TriggerDecision {
    None,
    Triggered,
    InjectMenuMask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChordMatch {
    /// 按住集合与绑定完全一致。
    Exact,
    /// 按住集合是绑定的前缀（键还不够）。
    Prefix,
    /// 出现绑定之外的键。
    Other,
}

fn binding_key_matches(key: &BindingKey, vk: u16, right: bool) -> bool {
    match key {
        BindingKey::Modifier { family, handed } => {
            key_kind(vk) == CaptureKind::Modifier(*family)
                && handed
                    .is_none_or(|side| side == if right { Handed::Right } else { Handed::Left })
        }
        BindingKey::Key(name) => name_to_vk(name) == Some(vk),
    }
}

fn chord_matches(pressed: &BTreeSet<u32>, keys: &[BindingKey]) -> ChordMatch {
    let mut remaining: Vec<&BindingKey> = keys.iter().collect();
    for slot in pressed {
        let vk = (slot & 0xFFFF) as u16;
        let right = (slot >> 16) & 1 == 1;
        match remaining
            .iter()
            .position(|key| binding_key_matches(key, vk, right))
        {
            Some(index) => {
                remaining.remove(index);
            }
            None => return ChordMatch::Other,
        }
    }
    if remaining.is_empty() {
        ChordMatch::Exact
    } else {
        ChordMatch::Prefix
    }
}

/// VoiceDictation 式触发状态机（钩子回退拥有录音快捷键时使用）：
/// 按下集合精确等于绑定组合即武装，第一次松开触发一次，直到全部松开
/// 才重新武装；期间出现多余键（污染）或 AltGr（Ctrl+右 Alt）都不触发。
/// 纯修饰键且含 Alt 的绑定在武装时要求注入一次菜单屏蔽键。
#[derive(Debug, Default)]
pub(crate) struct TriggerMachine {
    binding: Option<TriggerBinding>,
    pressed: BTreeSet<u32>,
    contaminated: bool,
    armed: bool,
    altgr: bool,
    menu_mask_sent: bool,
}

impl TriggerMachine {
    pub(crate) fn set_binding(&mut self, binding: Option<TriggerBinding>) {
        self.binding = binding;
        self.pressed.clear();
        self.contaminated = false;
        self.armed = false;
        self.altgr = false;
        self.menu_mask_sent = false;
    }

    fn contaminate(&mut self) {
        self.contaminated = true;
        self.armed = false;
    }

    /// AltGr 以 Ctrl+右 Alt 送出，永远不触发任何绑定。右 Alt 或以
    /// VK_RMENU 直达、或以带扩展标志的 VK_MENU 到达，两个物理槽位都算。
    fn altgr_active(&self) -> bool {
        let right_alt = self.pressed.contains(&(u32::from(VK_RMENU) | (1 << 16)))
            || self.pressed.contains(&(u32::from(VK_MENU) | (1 << 16)));
        right_alt && live_modifiers(&self.pressed) & MOD_CONTROL != 0
    }

    fn evaluate_down(&mut self, binding: &TriggerBinding) {
        if self.altgr {
            self.contaminate();
            return;
        }
        if self.altgr_active() {
            self.altgr = true;
            self.contaminate();
            return;
        }
        if self.contaminated {
            self.armed = false;
            return;
        }
        match chord_matches(&self.pressed, &binding.keys) {
            ChordMatch::Exact => self.armed = true,
            ChordMatch::Prefix => self.armed = false,
            ChordMatch::Other => self.contaminate(),
        }
    }

    pub(crate) fn event(&mut self, event: HookEvent) -> TriggerDecision {
        let Some(binding) = self.binding.clone() else {
            return TriggerDecision::None;
        };
        let slot = physical_slot(event);
        if event.down {
            if self.pressed.contains(&slot) {
                // 自动重复：同一物理键已经按住。
                return TriggerDecision::None;
            }
            if matches!(key_kind(event.vk), CaptureKind::Ignored) && !self.pressed.is_empty() {
                self.contaminate();
                return TriggerDecision::None;
            }
            self.pressed.insert(slot);
            self.evaluate_down(&binding);
            // 纯修饰键且含 Alt 的绑定：武装后、Alt 仍按住期间注入一次
            // 菜单屏蔽键，防止松开 Alt 时激活前台窗口的菜单栏。
            // AltGr 组合（Ctrl+右 Alt）在上面已经被污染，不会走到这里。
            if self.armed
                && !self.menu_mask_sent
                && binding.all_modifiers()
                && binding.involves_alt()
            {
                self.menu_mask_sent = true;
                return TriggerDecision::InjectMenuMask;
            }
            TriggerDecision::None
        } else {
            if !self.pressed.remove(&slot) {
                return TriggerDecision::None;
            }
            let fire = self.armed && !self.contaminated && !self.altgr;
            if fire {
                // 全部松开前不再触发第二次。
                self.contaminate();
            }
            if self.pressed.is_empty() {
                self.pressed.clear();
                self.contaminated = false;
                self.armed = false;
                self.altgr = false;
                self.menu_mask_sent = false;
            }
            if fire {
                TriggerDecision::Triggered
            } else {
                TriggerDecision::None
            }
        }
    }
}

pub(crate) use session::ShortcutCaptureSession;

#[cfg(target_os = "windows")]
mod session {
    use super::HookEvent;
    use futures::channel::mpsc::UnboundedReceiver;
    use std::cell::RefCell;
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, KBDLLHOOKSTRUCT, KBDLLHOOKSTRUCT_FLAGS, LLKHF_EXTENDED,
        LLKHF_LOWER_IL_INJECTED, MSG, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
        WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    /// Posted by the hook callback to wake the pump thread so it can drain the
    /// shared queue. `WM_APP` is safe for application use.
    const WAKE_MESSAGE: u32 = WM_APP + 0x100;
    const QUEUE_CAPACITY: usize = 128;

    thread_local! {
        static HOOK_QUEUE: RefCell<Option<SyncSender<HookEvent>>> =
            const { RefCell::new(None) };
    }

    /// Owns the dedicated hook thread. Dropping posts `WM_QUIT` to it; the
    /// thread unhooks and exits, so sessions never leak.
    pub(crate) struct ShortcutCaptureSession {
        thread_id: u32,
    }

    impl ShortcutCaptureSession {
        pub(crate) fn start() -> Option<(Self, UnboundedReceiver<HookEvent>)> {
            let (hook_tx, hook_rx) = sync_channel::<HookEvent>(QUEUE_CAPACITY);
            let (events_tx, events_rx) = futures::channel::mpsc::unbounded::<HookEvent>();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Option<u32>>();
            std::thread::Builder::new()
                .name("shortcut-capture-hook".into())
                .spawn(move || hook_thread(hook_tx, hook_rx, events_tx, ready_tx))
                .ok()?;
            let thread_id = ready_rx.recv().ok()??;
            Some((Self { thread_id }, events_rx))
        }
    }

    impl Drop for ShortcutCaptureSession {
        fn drop(&mut self) {
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn hook_thread(
        hook_tx: SyncSender<HookEvent>,
        hook_rx: Receiver<HookEvent>,
        events_tx: futures::channel::mpsc::UnboundedSender<HookEvent>,
        ready: std::sync::mpsc::Sender<Option<u32>>,
    ) {
        let thread_id = unsafe { GetCurrentThreadId() };
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) };
        match hook {
            Ok(hook) => {
                let _ = ready.send(Some(thread_id));
                HOOK_QUEUE.with(|queue| *queue.borrow_mut() = Some(hook_tx));
                let mut message = MSG::default();
                loop {
                    let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
                    if result.0 <= 0 {
                        break;
                    }
                    if message.message == WAKE_MESSAGE {
                        while let Ok(event) = hook_rx.try_recv() {
                            let _ = events_tx.unbounded_send(event);
                        }
                    }
                }
                HOOK_QUEUE.with(|queue| *queue.borrow_mut() = None);
                let _ = unsafe { UnhookWindowsHookEx(hook) };
            }
            Err(_) => {
                let _ = ready.send(None);
            }
        }
    }

    pub(super) fn hookable(flags: KBDLLHOOKSTRUCT_FLAGS, extra_info: usize) -> bool {
        // 低完整性注入的事件不可能来自用户的键盘。普通注入事件保留，
        // 让脚本化的端到端测试能驱动录入与触发；Anarlog 自己只合成菜单
        // 屏蔽键，用 dwExtraInfo 标记并在钩子里忽略它。
        !flags.contains(LLKHF_LOWER_IL_INJECTED) && extra_info != super::MENU_MASK_EXTRA_INFO
    }
    unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0
            && let Some(event) = hook_event(wparam, lparam)
        {
            HOOK_QUEUE.with(|queue| {
                if let Some(sender) = queue.borrow().as_ref()
                    && sender.try_send(event).is_ok()
                {
                    unsafe {
                        let _ = PostThreadMessageW(
                            GetCurrentThreadId(),
                            WAKE_MESSAGE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            });
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    fn hook_event(wparam: WPARAM, lparam: LPARAM) -> Option<HookEvent> {
        let down = match wparam.0 as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => true,
            WM_KEYUP | WM_SYSKEYUP => false,
            _ => return None,
        };
        let data = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if !hookable(data.flags, data.dwExtraInfo) {
            return None;
        }
        Some(HookEvent {
            down,
            vk: data.vkCode as u16,
            extended: data.flags.contains(LLKHF_EXTENDED),
            scan: data.scanCode,
        })
    }
}

/// Placeholder on non-Windows platforms: capture always uses the window
/// path there, so no hook session exists.
#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
mod session {
    use super::HookEvent;
    use futures::channel::mpsc::UnboundedReceiver;

    pub(crate) struct ShortcutCaptureSession;

    impl ShortcutCaptureSession {
        pub(crate) fn start() -> Option<(Self, UnboundedReceiver<HookEvent>)> {
            None
        }
    }
}

/// Reports whether another app has already registered `accelerator` as a
/// global hotkey, by transiently registering it ourselves.
#[cfg(target_os = "windows")]
pub(crate) fn probe_hotkey_available(accelerator: &str) -> std::result::Result<(), String> {
    use global_hotkey::hotkey::{HotKey, Modifiers};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
        UnregisterHotKey,
    };

    let hotkey = accelerator
        .parse::<HotKey>()
        .map_err(|error: global_hotkey::hotkey::HotKeyParseError| error.to_string())?;
    let mut modifiers = HOT_KEY_MODIFIERS(0);
    if hotkey.mods.contains(Modifiers::CONTROL) {
        modifiers |= MOD_CONTROL;
    }
    if hotkey.mods.contains(Modifiers::ALT) {
        modifiers |= MOD_ALT;
    }
    if hotkey.mods.contains(Modifiers::SHIFT) {
        modifiers |= MOD_SHIFT;
    }
    if hotkey.mods.contains(Modifiers::SUPER) {
        modifiers |= MOD_WIN;
    }
    let vk = code_to_vk(&hotkey.key).ok_or_else(|| format!("cannot probe key: {}", hotkey.key))?;
    const PROBE_HOTKEY_ID: i32 = 0x5C41;
    let probe =
        unsafe { RegisterHotKey(None, PROBE_HOTKEY_ID, modifiers | MOD_NOREPEAT, vk as u32) };
    match probe {
        Ok(()) => {
            let _ = unsafe { UnregisterHotKey(None, PROBE_HOTKEY_ID) };
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    }
}

/// Virtual key code for a `hotkey::Code`; covers everything the chord machine
/// can emit.
#[cfg(target_os = "windows")]
fn code_to_vk(code: &global_hotkey::hotkey::Code) -> Option<u16> {
    let name = code.to_string();
    if let Some(letter) = name.strip_prefix("Key")
        && let Some(letter) = letter.chars().next()
        && letter.is_ascii_uppercase()
    {
        return Some(letter as u16);
    }
    if let Some(digit) = name.strip_prefix("Digit")
        && let Ok(digit) = digit.parse::<u16>()
    {
        return Some(0x30 + digit);
    }
    if let Some(index) = name.strip_prefix('F')
        && let Ok(index) = index.parse::<u16>()
        && (1..=24).contains(&index)
    {
        return Some(0x6F + index);
    }
    Some(match name.as_str() {
        "Backspace" => 0x08,
        "Tab" => 0x09,
        "Enter" => 0x0D,
        "Escape" => 0x1B,
        "Space" => 0x20,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "End" => 0x23,
        "Home" => 0x24,
        "ArrowLeft" => 0x25,
        "ArrowUp" => 0x26,
        "ArrowRight" => 0x27,
        "ArrowDown" => 0x28,
        "Insert" => 0x2D,
        "Delete" => 0x2E,
        "Semicolon" => 0xBA,
        "Equal" => 0xBB,
        "Comma" => 0xBC,
        "Minus" => 0xBD,
        "Period" => 0xBE,
        "Slash" => 0xBF,
        "Backquote" => 0xC0,
        "BracketLeft" => 0xDB,
        "Backslash" => 0xDC,
        "BracketRight" => 0xDD,
        "Quote" => 0xDE,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VK_SHIFT: u16 = 0x10;
    const VK_CONTROL: u16 = 0x11;
    const VK_MENU: u16 = 0x12;
    const VK_R: u16 = 0x52;
    const VK_K: u16 = 0x4B;
    const VK_ESCAPE: u16 = 0x1B;
    const VK_TAB: u16 = 0x09;

    fn down(vk: u16) -> HookEvent {
        HookEvent {
            down: true,
            vk,
            extended: false,
            scan: 0,
        }
    }

    fn up(vk: u16) -> HookEvent {
        HookEvent {
            down: false,
            vk,
            extended: false,
            scan: 0,
        }
    }

    fn extended_down(vk: u16) -> HookEvent {
        HookEvent {
            down: true,
            vk,
            extended: true,
            scan: 0,
        }
    }

    fn feed(machine: &mut ChordCapture, events: &[HookEvent]) -> Vec<CaptureTransition> {
        events
            .iter()
            .copied()
            .map(|event| machine.event(event))
            .collect()
    }

    fn trigger_feed(machine: &mut TriggerMachine, events: &[HookEvent]) -> Vec<TriggerDecision> {
        events
            .iter()
            .copied()
            .map(|event| machine.event(event))
            .collect()
    }

    #[cfg(target_os = "windows")]
    fn trigger_machine_for(accelerator: &str) -> TriggerMachine {
        let mut machine = TriggerMachine::default();
        machine.set_binding(TriggerBinding::parse(accelerator));
        machine
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn trigger_fires_on_exact_chord_first_release() {
        let mut machine = trigger_machine_for("Control+Alt+KeyJ");
        let decisions = trigger_feed(
            &mut machine,
            &[down(VK_CONTROL), down(VK_MENU), down(0x4A), up(0x4A)],
        );
        assert_eq!(
            decisions,
            vec![
                TriggerDecision::None,
                TriggerDecision::None,
                TriggerDecision::None,
                TriggerDecision::Triggered,
            ]
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn trigger_ignores_modifier_auto_repeat() {
        let mut machine = trigger_machine_for("Control+Alt+KeyJ");
        let decisions = trigger_feed(
            &mut machine,
            &[
                down(VK_CONTROL),
                down(VK_CONTROL),
                down(VK_MENU),
                down(0x4A),
                up(0x4A),
            ],
        );
        assert_eq!(decisions.last(), Some(&TriggerDecision::Triggered));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn trigger_extra_key_contaminates_the_chord() {
        let mut machine = trigger_machine_for("Control+Alt+KeyJ");
        let decisions = trigger_feed(
            &mut machine,
            &[
                down(VK_CONTROL),
                down(VK_MENU),
                down(VK_K),
                down(0x4A),
                up(0x4A),
            ],
        );
        assert_eq!(decisions, vec![TriggerDecision::None; 5]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn trigger_does_not_refire_until_chord_fully_released() {
        let mut machine = trigger_machine_for("Control+Alt+KeyJ");
        // First press fires.
        let first = trigger_feed(
            &mut machine,
            &[down(VK_CONTROL), down(VK_MENU), down(0x4A), up(0x4A)],
        );
        assert_eq!(first.last(), Some(&TriggerDecision::Triggered));
        // J pressed again while modifiers stay held: contaminated, no fire.
        let second = trigger_feed(&mut machine, &[down(0x4A), up(0x4A)]);
        assert_eq!(second, vec![TriggerDecision::None, TriggerDecision::None]);
        // Full release re-arms; the next complete chord fires again.
        let third = trigger_feed(&mut machine, &[up(VK_MENU), up(VK_CONTROL)]);
        assert_eq!(third, vec![TriggerDecision::None, TriggerDecision::None]);
        let fourth = trigger_feed(
            &mut machine,
            &[down(VK_CONTROL), down(VK_MENU), down(0x4A), up(0x4A)],
        );
        assert_eq!(fourth.last(), Some(&TriggerDecision::Triggered));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn trigger_altgr_never_fires() {
        let mut machine = trigger_machine_for("Control+Alt+KeyJ");
        let decisions = trigger_feed(
            &mut machine,
            &[down(0xA2), extended_down(VK_MENU), down(0x4A), up(0x4A)],
        );
        assert_eq!(decisions, vec![TriggerDecision::None; 4]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn trigger_without_binding_never_fires() {
        let mut machine = TriggerMachine::default();
        let decisions = trigger_feed(
            &mut machine,
            &[down(VK_CONTROL), down(VK_MENU), down(0x4A), up(0x4A)],
        );
        assert_eq!(decisions, vec![TriggerDecision::None; 4]);
    }

    #[test]
    fn trigger_binding_parse_maps_accelerators() {
        use super::Handed;

        assert_eq!(
            TriggerBinding::parse("Control+Alt+KeyJ"),
            Some(TriggerBinding {
                keys: vec![
                    BindingKey::Modifier {
                        family: MOD_CONTROL,
                        handed: None
                    },
                    BindingKey::Modifier {
                        family: MOD_ALT,
                        handed: None
                    },
                    BindingKey::Key("KeyJ"),
                ],
            })
        );
        // 右 Alt 单键（VoiceDictation 的默认听写键）与左右组合都能解析。
        assert_eq!(
            TriggerBinding::parse("RightAlt"),
            Some(TriggerBinding {
                keys: vec![BindingKey::Modifier {
                    family: MOD_ALT,
                    handed: Some(Handed::Right),
                }],
            })
        );
        assert_eq!(
            TriggerBinding::parse("RightAlt+RightShift"),
            Some(TriggerBinding {
                keys: vec![
                    BindingKey::Modifier {
                        family: MOD_ALT,
                        handed: Some(Handed::Right),
                    },
                    BindingKey::Modifier {
                        family: MOD_SHIFT,
                        handed: Some(Handed::Right),
                    },
                ],
            })
        );
        assert!(TriggerBinding::parse("RightAlt+F9").is_some());
        assert_eq!(TriggerBinding::parse("not-a-key"), None);
    }

    #[test]
    fn submits_peak_chord_on_first_key_release() {
        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(
            &mut machine,
            &[down(VK_CONTROL), down(VK_MENU), down(VK_R), up(VK_R)],
        );
        assert_eq!(
            transitions,
            vec![
                CaptureTransition::None,
                CaptureTransition::None,
                CaptureTransition::None,
                CaptureTransition::Submit("LeftCtrl+LeftAlt+KeyR".into()),
            ]
        );
        // 泛指模式（听写）同一和弦输出泛指家族名，保持旧字符串兼容。
        let mut machine = ChordCapture::new(true, false);
        let transitions = feed(
            &mut machine,
            &[down(VK_CONTROL), down(VK_MENU), down(VK_R), up(VK_R)],
        );
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Control+Alt+KeyR".into()))
        );
    }

    #[test]
    fn subsequent_releases_do_not_submit_again() {
        let mut machine = ChordCapture::new(true, true);
        feed(
            &mut machine,
            &[down(VK_CONTROL), down(VK_MENU), down(VK_R), up(VK_R)],
        );
        assert_eq!(machine.event(up(VK_MENU)), CaptureTransition::None);
        assert_eq!(machine.event(up(VK_CONTROL)), CaptureTransition::None);
        assert_eq!(machine.event(down(VK_K)), CaptureTransition::None);
    }

    #[test]
    fn escape_cancels() {
        let mut machine = ChordCapture::new(true, true);
        assert_eq!(machine.event(down(VK_CONTROL)), CaptureTransition::None);
        assert_eq!(machine.event(down(VK_ESCAPE)), CaptureTransition::Cancel);
        assert_eq!(machine.event(up(VK_ESCAPE)), CaptureTransition::None);
    }

    #[test]
    fn tab_cancels_only_when_no_focus_stops() {
        let mut machine = ChordCapture::new(true, true);
        assert_eq!(machine.event(down(VK_TAB)), CaptureTransition::Cancel);

        let mut machine = ChordCapture::new(false, false);
        assert_eq!(machine.event(down(VK_TAB)), CaptureTransition::None);
        let transitions = feed(&mut machine, &[down(VK_CONTROL), down(VK_K), up(VK_K)]);
        assert_eq!(
            transitions,
            vec![
                CaptureTransition::None,
                CaptureTransition::None,
                CaptureTransition::Submit("Control+KeyK".into()),
            ]
        );
    }

    #[test]
    fn auto_repeat_is_ignored() {
        let mut machine = ChordCapture::new(true, true);
        feed(
            &mut machine,
            &[down(VK_CONTROL), down(VK_CONTROL), down(VK_CONTROL)],
        );
        let transitions = feed(&mut machine, &[down(VK_R), down(VK_R), up(VK_R)]);
        assert_eq!(
            transitions,
            vec![
                CaptureTransition::None,
                CaptureTransition::None,
                CaptureTransition::Submit("LeftCtrl+KeyR".into()),
            ]
        );
    }

    #[test]
    fn modifier_only_release_behaves_per_mode() {
        // 录音模式（VoiceDictation 语义）：单独按右 Alt，松开即提交
        // "RightAlt"。
        let mut machine = ChordCapture::new(true, true);
        assert_eq!(
            machine.event(extended_down(VK_MENU)),
            CaptureTransition::None
        );
        // 右 Alt 的松开事件同样带 extended 标志（Windows 对成对事件一致）。
        assert_eq!(
            machine.event(HookEvent {
                down: false,
                vk: VK_MENU,
                extended: true,
                scan: 0x38,
            }),
            CaptureTransition::Submit("RightAlt".into())
        );
        // 左 Alt 同理提交 "LeftAlt"；右 Alt+右 Shift 提交两键组合。
        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(
            &mut machine,
            &[
                extended_down(VK_MENU),
                HookEvent {
                    down: true,
                    vk: VK_SHIFT,
                    extended: false,
                    scan: 0x36,
                },
                HookEvent {
                    down: false,
                    vk: VK_SHIFT,
                    extended: false,
                    scan: 0x36,
                },
            ],
        );
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("RightAlt+RightShift".into()))
        );
        // 泛指模式（听写）：纯修饰键组合不提交，继续等待普通键。
        let mut machine = ChordCapture::new(true, false);
        assert_eq!(machine.event(down(VK_MENU)), CaptureTransition::None);
        assert_eq!(machine.event(up(VK_MENU)), CaptureTransition::None);
        let transitions = feed(&mut machine, &[down(VK_CONTROL), down(VK_K), up(VK_K)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Control+KeyK".into()))
        );
    }

    #[test]
    fn first_non_modifier_key_wins_the_chord() {
        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(&mut machine, &[down(VK_R), down(VK_K), up(VK_K), up(VK_R)]);
        assert_eq!(
            transitions,
            vec![
                CaptureTransition::None,
                CaptureTransition::None,
                CaptureTransition::Submit("KeyK+KeyR".into()),
                CaptureTransition::None,
            ]
        );
    }

    #[test]
    fn restart_after_submit_keeps_held_modifiers() {
        let mut machine = ChordCapture::new(true, true);
        feed(
            &mut machine,
            &[down(VK_CONTROL), down(VK_MENU), down(VK_R), up(VK_R)],
        );
        machine.restart_after_submit();
        let transitions = feed(&mut machine, &[down(VK_K), up(VK_K)]);
        assert_eq!(
            transitions,
            vec![
                CaptureTransition::None,
                CaptureTransition::Submit("LeftCtrl+LeftAlt+KeyK".into()),
            ]
        );
    }

    #[test]
    fn right_alt_is_alt() {
        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(
            &mut machine,
            &[extended_down(VK_MENU), down(VK_R), up(VK_R)],
        );
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("RightAlt+KeyR".into()))
        );
    }

    #[test]
    fn right_shift_uses_scan_code() {
        let mut machine = ChordCapture::new(true, true);
        let right = HookEvent {
            down: true,
            vk: VK_SHIFT,
            extended: false,
            scan: 0x36,
        };
        let transitions = feed(&mut machine, &[right, down(VK_R), up(VK_R)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("RightShift+KeyR".into()))
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn probe_reports_foreign_registration() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
        };
        // Hold Ctrl+Alt+J like a foreign app would (same thread is enough:
        // RegisterHotKey collision checks are per-desktop, not per-process).
        let held =
            unsafe { RegisterHotKey(None, 0x7A11, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x4A) };
        assert!(held.is_ok(), "foreign registration failed: {held:?}");
        assert!(
            probe_hotkey_available("Control+Alt+KeyJ").is_err(),
            "probe must report Ctrl+Alt+J as taken while foreign registration is alive"
        );
        assert!(
            probe_hotkey_available("Control+Alt+KeyK").is_ok(),
            "probe must report an unrelated combination as free"
        );
        unsafe { UnregisterHotKey(None, 0x7A11) }.ok();
    }

    #[test]
    fn left_and_right_modifiers_are_distinct_slots() {
        let mut machine = ChordCapture::new(true, true);
        let left = down(VK_CONTROL);
        let right = extended_down(VK_CONTROL);
        feed(&mut machine, &[left, right, left]);
        let transitions = feed(&mut machine, &[down(VK_R), up(VK_R)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("LeftCtrl+RightCtrl+KeyR".into()))
        );
    }

    #[test]
    fn unmapped_keys_do_not_submit() {
        // 无法命名的键完全跳过：其按下/松开都不影响录入状态。
        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(
            &mut machine,
            &[down(0x60), up(0x60), down(VK_CONTROL), up(VK_CONTROL)],
        );
        assert_eq!(transitions[0], CaptureTransition::None);
        assert_eq!(transitions[1], CaptureTransition::None);
        // 泛指模式：Ctrl+无名键后松开无名键，再松开 Ctrl 不提交
        // （纯修饰键组合在泛指模式不可用）。
        let mut machine = ChordCapture::new(true, false);
        let transitions = feed(
            &mut machine,
            &[down(VK_CONTROL), down(0x60), up(0x60), up(VK_CONTROL)],
        );
        assert_eq!(transitions, vec![CaptureTransition::None; 4]);
    }

    #[test]
    fn handed_modifier_codes_map_to_their_family() {
        // The low-level hook can deliver either the generic modifier codes
        // (VK_SHIFT/VK_CONTROL/VK_MENU) or the handed ones (0xA0..0xA5,
        // 0x5B/0x5C). Both families must map to the same modifier bits:
        // regression for Ctrl+Alt+K being captured as Ctrl+Super+K when the
        // injected left Alt arrived as VK_LMENU (0xA4).
        for (vk, expected) in [
            (0x10u16, MOD_SHIFT),
            (0xA0, MOD_SHIFT),
            (0xA1, MOD_SHIFT),
            (0x11, MOD_CONTROL),
            (0xA2, MOD_CONTROL),
            (0xA3, MOD_CONTROL),
            (0x12, MOD_ALT),
            (0xA4, MOD_ALT),
            (0xA5, MOD_ALT),
            (0x5B, MOD_SUPER),
            (0x5C, MOD_SUPER),
        ] {
            assert_eq!(
                key_kind(vk),
                CaptureKind::Modifier(expected),
                "vk={vk:#06x}"
            );
        }
        let mut machine = ChordCapture::new(true, true);
        // Ctrl+Alt+K with Alt delivered as VK_LMENU must submit
        // LeftCtrl+LeftAlt+KeyK（0xA4 即 VK_LMENU，归属左 Alt 家族）。
        let transitions = feed(
            &mut machine,
            &[down(VK_CONTROL), down(0xA4), down(VK_K), up(VK_K)],
        );
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("LeftCtrl+LeftAlt+KeyK".into()))
        );
    }

    #[test]
    fn maps_function_digits_and_punctuation() {
        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(&mut machine, &[down(VK_CONTROL), down(0x70), up(0x70)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("LeftCtrl+F1".into()))
        );

        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(&mut machine, &[down(0x32), up(0x32)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Digit2".into()))
        );

        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(&mut machine, &[down(0x7B), up(0x7B)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("F12".into()))
        );

        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(&mut machine, &[down(0xBA), up(0xBA)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Semicolon".into()))
        );

        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(&mut machine, &[down(0x20), up(0x20)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Space".into()))
        );

        let mut machine = ChordCapture::new(true, true);
        let transitions = feed(&mut machine, &[down(0x0D), up(0x0D)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Enter".into()))
        );
    }

    #[test]
    fn accelerator_orders_modifiers_like_record() {
        assert_eq!(
            accelerator(MOD_CONTROL | MOD_ALT, "KeyR"),
            "Control+Alt+KeyR"
        );
        assert_eq!(accelerator(0, "KeyK"), "KeyK");
        assert_eq!(
            accelerator(MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_SUPER, "KeyR"),
            "Control+Alt+Shift+Super+KeyR"
        );
    }

    #[test]
    fn modifier_bits_match_modifier_names() {
        assert_eq!(modifier_bits(true, false, false, false), MOD_CONTROL);
        assert_eq!(modifier_bits(false, true, false, false), MOD_ALT);
        assert_eq!(modifier_bits(false, false, true, false), MOD_SHIFT);
        assert_eq!(modifier_bits(false, false, false, true), MOD_SUPER);
        assert_eq!(modifier_bits(true, true, true, true), 0b1111);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn code_to_vk_matches_virtual_key_codes() {
        use global_hotkey::hotkey::Code;
        assert_eq!(code_to_vk(&Code::KeyR), Some(0x52));
        assert_eq!(code_to_vk(&Code::KeyA), Some(0x41));
        assert_eq!(code_to_vk(&Code::Digit0), Some(0x30));
        assert_eq!(code_to_vk(&Code::Digit9), Some(0x39));
        assert_eq!(code_to_vk(&Code::F1), Some(0x70));
        assert_eq!(code_to_vk(&Code::F12), Some(0x7B));
        assert_eq!(code_to_vk(&Code::Space), Some(0x20));
        assert_eq!(code_to_vk(&Code::Semicolon), Some(0xBA));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn hookable_rejects_lower_integrity_injection_only() {
        use windows::Win32::UI::WindowsAndMessaging::{
            KBDLLHOOKSTRUCT_FLAGS, LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED,
        };
        assert!(session::hookable(KBDLLHOOKSTRUCT_FLAGS(0), 0));
        assert!(session::hookable(LLKHF_EXTENDED, 0));
        assert!(session::hookable(LLKHF_INJECTED, 0));
        assert!(!session::hookable(LLKHF_LOWER_IL_INJECTED, 0));
        assert!(!session::hookable(
            LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED,
            0
        ));
        // 我们自己注入的菜单屏蔽键（dwExtraInfo 打标）也要忽略。
        assert!(!session::hookable(
            KBDLLHOOKSTRUCT_FLAGS(0),
            MENU_MASK_EXTRA_INFO
        ));
    }
}
