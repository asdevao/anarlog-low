//! Shortcut capture for Windows.
//!
//! The normal capture path listens for GPUI `key_down` events on a focused
//! element. When another app has registered a combination with
//! `RegisterHotKey`, Windows swallows the "down" message for the focused
//! window, so the normal path records nothing. A `WH_KEYBOARD_LL` hook still
//! observes every event, so during capture we install one on a dedicated
//! thread and run the same chord state machine on the main thread.

use std::collections::BTreeSet;

pub(crate) const MOD_CONTROL: u8 = 0b0001;
pub(crate) const MOD_ALT: u8 = 0b0010;
pub(crate) const MOD_SHIFT: u8 = 0b0100;
pub(crate) const MOD_SUPER: u8 = 0b1000;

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
        0x2D => CaptureKind::Key("Insert"),
        0x2E => CaptureKind::Key("Delete"),
        0x30..=0x39 => CaptureKind::Key(DIGITS[(vk - 0x30) as usize]),
        0x41..=0x5A => CaptureKind::Key(LETTERS[(vk - 0x41) as usize]),
        0x10 | 0xA0 | 0xA1 => CaptureKind::Modifier(MOD_SHIFT),
        0x11 | 0xA2 | 0xA3 => CaptureKind::Modifier(MOD_CONTROL),
        VK_MENU | VK_LMENU | VK_RMENU => CaptureKind::Modifier(MOD_ALT),
        0x5B | 0x5C => CaptureKind::Modifier(MOD_SUPER),
        0x70..=0x87 => CaptureKind::Key(FUNCTION_KEYS[(vk - 0x70) as usize]),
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

/// Chord state machine: collect every key held down, and submit the peak set
/// when the first non-modifier key is released. Runs on the main thread; the
/// hook thread only forwards classified events.
#[derive(Debug, Default)]
pub(crate) struct ChordCapture {
    tab_cancels: bool,
    pressed: BTreeSet<u32>,
    peak_mods: u8,
    peak_key: Option<&'static str>,
    finished: bool,
}

impl ChordCapture {
    pub(crate) fn new(tab_cancels: bool) -> Self {
        Self {
            tab_cancels,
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
            // Auto-repeat: the same physical key is already down.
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
            CaptureKind::Modifier(bit) => {
                self.pressed.insert(slot);
                self.peak_mods |= bit;
                CaptureTransition::None
            }
            CaptureKind::Key(name) => {
                self.pressed.insert(slot);
                if self.peak_key.is_none() {
                    self.peak_key = Some(name);
                }
                CaptureTransition::None
            }
            CaptureKind::Ignored => {
                self.pressed.insert(slot);
                CaptureTransition::None
            }
        }
    }

    fn key_up(&mut self, event: HookEvent) -> CaptureTransition {
        if matches!(key_kind(event.vk), CaptureKind::Cancel) {
            // Escape/Tab "up" never submits; cancel already fired on "down".
            return CaptureTransition::None;
        }
        self.pressed.remove(&physical_slot(event));
        if let Some(key) = self.peak_key {
            self.finished = true;
            CaptureTransition::Submit(accelerator(self.peak_mods, key))
        } else {
            self.peak_mods = live_modifiers(&self.pressed);
            CaptureTransition::None
        }
    }

    /// Keep capturing after a submit (e.g. the shortcut is taken and the user
    /// must try again) while modifiers are still held down.
    #[cfg(test)]
    pub(crate) fn restart_after_submit(&mut self) {
        self.finished = false;
        self.peak_key = None;
        self.peak_mods = live_modifiers(&self.pressed);
    }
}

/// A parsed trigger binding: modifier family bits plus the main key's
/// virtual-key code, so the hook path can match it against the live chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TriggerBinding {
    mods: u8,
    vk: u16,
}

impl TriggerBinding {
    /// Parses an accelerator string like `Control+Alt+KeyJ`. Returns `None`
    /// when the string does not map onto the hook's key coverage.
    #[cfg(target_os = "windows")]
    pub(crate) fn parse(accelerator: &str) -> Option<Self> {
        use global_hotkey::hotkey::{HotKey, Modifiers};

        let hotkey = accelerator.parse::<HotKey>().ok()?;
        let mut mods = 0;
        if hotkey.mods.contains(Modifiers::CONTROL) {
            mods |= MOD_CONTROL;
        }
        if hotkey.mods.contains(Modifiers::ALT) {
            mods |= MOD_ALT;
        }
        if hotkey.mods.contains(Modifiers::SHIFT) {
            mods |= MOD_SHIFT;
        }
        if hotkey.mods.contains(Modifiers::SUPER) {
            mods |= MOD_SUPER;
        }
        let vk = code_to_vk(&hotkey.key)?;
        Some(Self { mods, vk })
    }
}

/// Whether a hook event sequence fired the bound shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TriggerDecision {
    None,
    Triggered,
}

/// VoiceDictation-style trigger state machine for the recording shortcut
/// when the keyboard-hook fallback owns it: the chord fires once the user
/// presses exactly the bound combination and then releases the first key of
/// it, as long as the chord was never contaminated (extra or unmapped keys)
/// and no AltGr (Ctrl + RightAlt) took part. Fully releasing the chord
/// rearms the machine for the next trigger.
#[derive(Debug, Default)]
pub(crate) struct TriggerMachine {
    binding: Option<TriggerBinding>,
    pressed: BTreeSet<u32>,
    contaminated: bool,
    armed: bool,
    altgr: bool,
}

impl TriggerMachine {
    pub(crate) fn set_binding(&mut self, binding: Option<TriggerBinding>) {
        self.binding = binding;
        self.pressed.clear();
        self.contaminated = false;
        self.armed = false;
        self.altgr = false;
    }

    fn contaminate(&mut self) {
        self.contaminated = true;
        self.armed = false;
    }

    /// AltGr is delivered as Ctrl + right Alt and must never fire bindings.
    /// Right Alt arrives either as VK_RMENU directly or as VK_MENU with the
    /// extended flag; both physical slots count.
    fn altgr_active(&self) -> bool {
        let right_alt = self.pressed.contains(&(u32::from(VK_RMENU) | (1 << 16)))
            || self.pressed.contains(&(u32::from(VK_MENU) | (1 << 16)));
        right_alt && live_modifiers(&self.pressed) & MOD_CONTROL != 0
    }

    fn evaluate_down(&mut self, binding: TriggerBinding) {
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
        let mods = live_modifiers(&self.pressed);
        let mut main_keys = 0u32;
        for slot in &self.pressed {
            match key_kind((slot & 0xFFFF) as u16) {
                CaptureKind::Modifier(_) => {}
                CaptureKind::Key(_) | CaptureKind::Cancel | CaptureKind::Ignored => {
                    if (slot & 0xFFFF) as u16 == binding.vk {
                        main_keys += 1;
                    } else {
                        self.contaminate();
                        return;
                    }
                }
            }
        }
        if mods == binding.mods && main_keys == 1 {
            self.armed = true;
        } else if mods & !binding.mods == 0 && main_keys == 0 {
            // A prefix of the bound chord; wait for the remaining keys.
            self.armed = false;
        } else {
            self.contaminate();
        }
    }

    pub(crate) fn event(&mut self, event: HookEvent) -> TriggerDecision {
        use TriggerDecision::{None, Triggered};

        let Some(binding) = self.binding else {
            return None;
        };
        let slot = physical_slot(event);
        if event.down {
            if self.pressed.contains(&slot) {
                // Auto-repeat: the same physical key is already down.
                return None;
            }
            if matches!(key_kind(event.vk), CaptureKind::Ignored) && !self.pressed.is_empty() {
                self.contaminate();
                return None;
            }
            self.pressed.insert(slot);
            self.evaluate_down(binding);
            None
        } else {
            if !self.pressed.remove(&slot) {
                return None;
            }
            let fire = self.armed && !self.contaminated && !self.altgr;
            if fire {
                // Block a second fire until the chord is fully released.
                self.contaminate();
            }
            if self.pressed.is_empty() {
                self.pressed.clear();
                self.contaminated = false;
                self.armed = false;
                self.altgr = false;
            }
            if fire { Triggered } else { None }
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

    pub(super) fn hookable(flags: KBDLLHOOKSTRUCT_FLAGS) -> bool {
        // Lower-integrity injected events never come from the user's keyboard.
        // Plain injected events are kept so scripted end-to-end tests can
        // exercise capture; Anarlog never synthesizes keys itself.
        !flags.contains(LLKHF_LOWER_IL_INJECTED)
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
        if !hookable(data.flags) {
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

    #[cfg(target_os = "windows")]
    #[test]
    fn trigger_binding_parse_maps_accelerators() {
        assert_eq!(
            TriggerBinding::parse("Control+Alt+KeyJ"),
            Some(TriggerBinding {
                mods: MOD_CONTROL | MOD_ALT,
                vk: 0x4A,
            })
        );
        assert_eq!(
            TriggerBinding::parse("Shift+KeyR"),
            Some(TriggerBinding {
                mods: MOD_SHIFT,
                vk: 0x52,
            })
        );
        assert_eq!(TriggerBinding::parse("not-a-key"), None);
    }

    #[test]
    fn submits_peak_chord_on_first_key_release() {
        let mut machine = ChordCapture::new(true);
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
                CaptureTransition::Submit("Control+Alt+KeyR".into()),
            ]
        );
    }

    #[test]
    fn subsequent_releases_do_not_submit_again() {
        let mut machine = ChordCapture::new(true);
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
        let mut machine = ChordCapture::new(true);
        assert_eq!(machine.event(down(VK_CONTROL)), CaptureTransition::None);
        assert_eq!(machine.event(down(VK_ESCAPE)), CaptureTransition::Cancel);
        assert_eq!(machine.event(up(VK_ESCAPE)), CaptureTransition::None);
    }

    #[test]
    fn tab_cancels_only_when_no_focus_stops() {
        let mut machine = ChordCapture::new(true);
        assert_eq!(machine.event(down(VK_TAB)), CaptureTransition::Cancel);

        let mut machine = ChordCapture::new(false);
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
        let mut machine = ChordCapture::new(true);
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
                CaptureTransition::Submit("Control+KeyR".into()),
            ]
        );
    }

    #[test]
    fn modifier_only_release_keeps_waiting() {
        let mut machine = ChordCapture::new(true);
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
        let mut machine = ChordCapture::new(true);
        let transitions = feed(&mut machine, &[down(VK_R), down(VK_K), up(VK_K), up(VK_R)]);
        assert_eq!(
            transitions,
            vec![
                CaptureTransition::None,
                CaptureTransition::None,
                CaptureTransition::Submit("KeyR".into()),
                CaptureTransition::None,
            ]
        );
    }

    #[test]
    fn restart_after_submit_keeps_held_modifiers() {
        let mut machine = ChordCapture::new(true);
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
                CaptureTransition::Submit("Control+Alt+KeyK".into()),
            ]
        );
    }

    #[test]
    fn right_alt_is_alt() {
        let mut machine = ChordCapture::new(true);
        let transitions = feed(
            &mut machine,
            &[extended_down(VK_MENU), down(VK_R), up(VK_R)],
        );
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Alt+KeyR".into()))
        );
    }

    #[test]
    fn right_shift_uses_scan_code() {
        let mut machine = ChordCapture::new(true);
        let right = HookEvent {
            down: true,
            vk: VK_SHIFT,
            extended: false,
            scan: 0x36,
        };
        let transitions = feed(&mut machine, &[right, down(VK_R), up(VK_R)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Shift+KeyR".into()))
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
        let mut machine = ChordCapture::new(true);
        let left = down(VK_CONTROL);
        let right = extended_down(VK_CONTROL);
        feed(&mut machine, &[left, right, left]);
        let transitions = feed(&mut machine, &[down(VK_R), up(VK_R)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Control+KeyR".into()))
        );
    }

    #[test]
    fn unmapped_keys_do_not_submit() {
        let mut machine = ChordCapture::new(true);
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
        let mut machine = ChordCapture::new(true);
        // Ctrl+Alt+K with Alt delivered as VK_LMENU must submit Ctrl+Alt+K.
        let transitions = feed(
            &mut machine,
            &[down(VK_CONTROL), down(0xA4), down(VK_K), up(VK_K)],
        );
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Control+Alt+KeyK".into()))
        );
    }

    #[test]
    fn maps_function_digits_and_punctuation() {
        let mut machine = ChordCapture::new(true);
        let transitions = feed(&mut machine, &[down(VK_CONTROL), down(0x70), up(0x70)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Control+F1".into()))
        );

        let mut machine = ChordCapture::new(true);
        let transitions = feed(&mut machine, &[down(0x32), up(0x32)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Digit2".into()))
        );

        let mut machine = ChordCapture::new(true);
        let transitions = feed(&mut machine, &[down(0x7B), up(0x7B)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("F12".into()))
        );

        let mut machine = ChordCapture::new(true);
        let transitions = feed(&mut machine, &[down(0xBA), up(0xBA)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Semicolon".into()))
        );

        let mut machine = ChordCapture::new(true);
        let transitions = feed(&mut machine, &[down(0x20), up(0x20)]);
        assert_eq!(
            transitions.last(),
            Some(&CaptureTransition::Submit("Space".into()))
        );

        let mut machine = ChordCapture::new(true);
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
        assert!(session::hookable(KBDLLHOOKSTRUCT_FLAGS(0)));
        assert!(session::hookable(LLKHF_EXTENDED));
        assert!(session::hookable(LLKHF_INJECTED));
        assert!(!session::hookable(LLKHF_LOWER_IL_INJECTED));
        assert!(!session::hookable(LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED));
    }
}
