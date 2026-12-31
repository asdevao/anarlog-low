use std::mem::size_of;
use std::sync::OnceLock;
use std::time::Duration;

use desktop_runtime::{Result as ServiceResult, ServiceError};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, HANDLE, HWND, LPARAM, RPC_E_CHANGED_MODE,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Ole::{
    SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::System::Variant::VariantToBoolean;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationValuePattern, UIA_ComboBoxControlTypeId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_IsReadOnlyAttributeId, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RETURN, VK_RWIN, VK_SHIFT, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId,
};
use windows::core::{BOOL, PWSTR};

use super::clipboard::{self, ClipboardBackup, ClipboardBackupOutcome, ClipboardRestoreOutcome};
use super::{Insertion, NativeInsertion, validate};

/// Extra-info tag attached to every synthetic `SendInput` event emitted here
/// (`"VDIN"` in ASCII), inherited from the reference implementation.
const SYNTHETIC_INPUT_EXTRA_INFO: usize = 0x5644_494E;

/// Polls while waiting for held modifier keys to be released: 50 × 20 ms.
const MODIFIER_WAIT_POLLS: usize = 50;
const MODIFIER_WAIT_STEP: Duration = Duration::from_millis(20);

/// Settle time before reading the focused control's text again after
/// `Ctrl+V`: applications update their text asynchronously.
const PASTE_MIN_SETTLE: Duration = Duration::from_millis(250);
const PASTE_CONFIRM_POLL_STEP: Duration = Duration::from_millis(80);
const PASTE_CONFIRM_MAX_POLLS: usize = 8;

/// Maximum characters requested from a UIA document range when comparing
/// pre- and post-paste text.
const MAX_SNAPSHOT_CHARS: i32 = 8192;

const FIELD_CHANGED: &str =
    "The focused text field changed. Copy your last dictation from Settings > Dictation.";
const KEYS_HELD: &str = "Release the shortcut keys before inserting text. Copy your last dictation from Settings > Dictation.";
const BLOCKED: &str = "Windows blocked the dictation. Elevated apps may block text insertion. Copy your last dictation from Settings > Dictation.";
const PARTIAL: &str = "Windows could not insert the entire dictation. Check the field before copying your last dictation. Elevated apps may block text insertion.";
const ELEVATED_COPIED: &str = "An elevated app is in the foreground, so Anarlog cannot type into it. The dictation was copied; press Ctrl+V to insert it.";
const NOT_CONSUMED_COPIED: &str =
    "The text field did not accept the paste. The dictation was copied; press Ctrl+V to insert it.";
const NOT_CONSUMED: &str = "The text field did not accept the paste, and the clipboard changed afterwards. Try dictating again.";

impl Insertion for NativeInsertion {
    fn capture(&self) -> ServiceResult<String> {
        with_focused(|element| identity(&element)).map_err(failed)
    }

    fn insert(&self, target: &str, text: &str) -> ServiceResult<()> {
        validate(text)?;
        insert(target, text).map_err(failed)
    }
}

fn failed(message: String) -> ServiceError {
    ServiceError::Failed(message.into())
}

struct Com {
    initialized: bool,
}

impl Com {
    /// The worker threads that reach this code share a pool, and a thread keeps
    /// the apartment mode an earlier task gave it. When that mode is not the one
    /// asked for here, Windows answers `RPC_E_CHANGED_MODE`; COM is still usable
    /// on the thread and the call changed nothing, so the apartment is left as
    /// found. Every other outcome either initialized COM on this thread and must
    /// be balanced, or failed.
    fn initialize() -> Result<Self, String> {
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if result == RPC_E_CHANGED_MODE {
            return Ok(Self { initialized: false });
        }
        result.ok().map_err(|error| error.to_string())?;
        Ok(Self { initialized: true })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

fn with_focused<T>(
    work: impl FnOnce(IUIAutomationElement) -> Result<T, String>,
) -> Result<T, String> {
    let _com = Com::initialize()?;
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| e.to_string())?;
    let element = unsafe { automation.GetFocusedElement() }.map_err(|e| e.to_string())?;
    if unsafe { element.CurrentIsPassword() }
        .map_err(|e| e.to_string())?
        .as_bool()
    {
        return Err("Dictation is unavailable in password fields.".into());
    }
    let control = unsafe { element.CurrentControlType() }.map_err(|e| e.to_string())?;
    if ![
        UIA_EditControlTypeId,
        UIA_DocumentControlTypeId,
        UIA_ComboBoxControlTypeId,
    ]
    .contains(&control)
        || !unsafe { element.CurrentIsEnabled() }
            .map_err(|e| e.to_string())?
            .as_bool()
    {
        return Err("Focus an editable text field before dictating.".into());
    }
    let read_only = unsafe {
        if let Ok(value) = element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
            value.CurrentIsReadOnly()
        } else {
            element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .and_then(|text| text.DocumentRange())
                .and_then(|range| range.GetAttributeValue(UIA_IsReadOnlyAttributeId))
                .and_then(|value| VariantToBoolean(&value))
        }
    }.map_err(|_| "This field does not expose whether it is editable. Copy your last dictation from Settings > Dictation.".to_string())?;
    if read_only.as_bool() {
        return Err("Focus an editable text field before dictating.".into());
    }
    work(element)
}

fn identity(element: &IUIAutomationElement) -> Result<String, String> {
    unsafe {
        let array = element.GetRuntimeId().map_err(|e| e.to_string())?;
        let result = (|| -> windows::core::Result<Vec<i32>> {
            let lower = SafeArrayGetLBound(array, 1)?;
            let upper = SafeArrayGetUBound(array, 1)?;
            let mut values = Vec::new();
            for index in lower..=upper {
                let mut value = 0_i32;
                SafeArrayGetElement(array, &index, (&mut value as *mut i32).cast())?;
                values.push(value);
            }
            Ok(values)
        })();
        let _ = SafeArrayDestroy(array);
        let values = result.map_err(|e| e.to_string())?;
        if values.is_empty() {
            return Err("This text field does not expose an accessibility identity.".into());
        }
        serde_json::to_string(&values).map_err(|e| e.to_string())
    }
}

fn focused(target: &str) -> bool {
    with_focused(|element| identity(&element)).is_ok_and(|focused| focused == target)
}

fn modifiers_held() -> bool {
    [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
        .iter()
        .any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0)
}

/// Waits for held modifier keys to be released; `false` when they are still
/// held after every poll.
fn wait_for_modifiers() -> bool {
    if !modifiers_held() {
        return true;
    }
    for _ in 0..MODIFIER_WAIT_POLLS {
        std::thread::sleep(MODIFIER_WAIT_STEP);
        if !modifiers_held() {
            return true;
        }
    }
    false
}

/// Reads the focused control's text via `ValuePattern` or `TextPattern` so the
/// paste flow can verify whether the text actually changed.
fn focused_text() -> Option<String> {
    let _com = Com::initialize().ok()?;
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let element = unsafe { automation.GetFocusedElement() }.ok()?;
    if let Ok(value) =
        unsafe { element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
        && let Ok(text) = unsafe { value.CurrentValue() }
    {
        return Some(text.to_string());
    }
    let text =
        unsafe { element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
            .ok()?;
    let range = unsafe { text.DocumentRange() }.ok()?;
    let snapshot = unsafe { range.GetText(MAX_SNAPSHOT_CHARS) }.ok()?;
    Some(snapshot.to_string())
}

/// Pure verdict of the paste-consumption observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Consumption {
    Confirmed,
    NotConsumed,
    Unverifiable,
}

/// Pure classification of what was observed about the focused control's text
/// after `Ctrl+V`.
fn classify_consumption(
    before: &str,
    saw_changed_text: bool,
    saw_unchanged_snapshot: bool,
    text: &str,
) -> Consumption {
    if saw_changed_text {
        Consumption::Confirmed
    } else if saw_unchanged_snapshot && !before.contains(text) {
        Consumption::NotConsumed
    } else {
        Consumption::Unverifiable
    }
}

/// Pure decision of what to do after the paste-consumption probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PasteVerdict {
    /// The paste succeeded and the clipboard is unchanged: restore the backup.
    OkRestore,
    /// The paste succeeded but the clipboard changed meanwhile: keep it.
    OkNoRestore,
    /// Nothing was pasted; the dictation is still on the clipboard.
    NotConsumedCopied,
    /// Nothing was pasted and the clipboard changed: no copy to fall back to.
    NotConsumed,
}

fn paste_verdict(consumption: Consumption, sequence_changed: bool) -> PasteVerdict {
    match (consumption, sequence_changed) {
        (Consumption::NotConsumed, false) => PasteVerdict::NotConsumedCopied,
        (Consumption::NotConsumed, true) => PasteVerdict::NotConsumed,
        (_, true) => PasteVerdict::OkNoRestore,
        (_, false) => PasteVerdict::OkRestore,
    }
}

/// Pure routing decision after inspecting the clipboard for backup: the
/// clipboard is safe to overwrite exactly when a backup succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsertionRoute {
    PasteViaClipboard,
    TypeUnicode,
}

fn route_after_backup(
    outcome: &ClipboardBackupOutcome,
) -> (InsertionRoute, Option<&ClipboardBackup>) {
    match outcome {
        ClipboardBackupOutcome::BackedUp(backup) => {
            (InsertionRoute::PasteViaClipboard, Some(backup))
        }
        ClipboardBackupOutcome::UnsafeToOverwrite | ClipboardBackupOutcome::OpenFailed(_) => {
            (InsertionRoute::TypeUnicode, None)
        }
    }
}

fn keyboard_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SYNTHETIC_INPUT_EXTRA_INFO,
            },
        },
    }
}

/// Emits `Ctrl+V` via `SendInput`, tagged as synthetic input.
fn send_ctrl_v() -> Result<(), String> {
    let inputs = [
        keyboard_input(VK_CONTROL, 0, KEYBD_EVENT_FLAGS(0)),
        keyboard_input(VK_V, 0, KEYBD_EVENT_FLAGS(0)),
        keyboard_input(VK_V, 0, KEYEVENTF_KEYUP),
        keyboard_input(VK_CONTROL, 0, KEYEVENTF_KEYUP),
    ];
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) } as usize;
    if sent == inputs.len() {
        Ok(())
    } else {
        Err(format!(
            "SendInput inserted {sent} of {} events",
            inputs.len()
        ))
    }
}

/// Pure plan of the synthetic input events for typing `text` directly:
/// `\n` (and a lone `\r`) become `VK_RETURN`, and a `\r` directly before a
/// `\n` is dropped.
fn unicode_inputs(text: &str) -> Vec<INPUT> {
    let mut inputs = Vec::with_capacity(text.len() * 2);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' && chars.peek() == Some(&'\n') {
            continue;
        }
        if ch == '\n' || ch == '\r' {
            inputs.push(keyboard_input(VK_RETURN, 0, KEYBD_EVENT_FLAGS(0)));
            inputs.push(keyboard_input(VK_RETURN, 0, KEYEVENTF_KEYUP));
            continue;
        }
        let mut utf16 = [0u16; 2];
        for unit in ch.encode_utf16(&mut utf16) {
            inputs.push(keyboard_input(VIRTUAL_KEY(0), *unit, KEYEVENTF_UNICODE));
            inputs.push(keyboard_input(
                VIRTUAL_KEY(0),
                *unit,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
            ));
        }
    }
    inputs
}

/// Types `text` directly via `SendInput` + `KEYEVENTF_UNICODE` without
/// touching the clipboard.
fn type_unicode(text: &str) -> Result<(), String> {
    let inputs = unicode_inputs(text);
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) } as usize;
    match sent {
        0 => Err(BLOCKED.into()),
        sent if sent == inputs.len() => Ok(()),
        _ => Err(PARTIAL.into()),
    }
}

/// RAII wrapper for a Win32 `HANDLE` that closes it on drop.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Pure UIPI check: a non-elevated process cannot inject input into an
/// elevated target window.
fn is_blocked_by_uipi(target_elevated: bool, self_elevated: bool) -> bool {
    target_elevated && !self_elevated
}

/// Returns whether the current process is running elevated (Administrator).
/// Cached once for the lifetime of the process.
fn is_current_process_elevated() -> bool {
    static ELEVATED: OnceLock<bool> = OnceLock::new();
    *ELEVATED.get_or_init(|| unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let _token_guard = OwnedHandle(token);
        query_token_elevated(token).unwrap_or(false)
    })
}

/// Queries whether the process identified by `pid` is elevated. When the
/// current process is not elevated and opening the target fails with access
/// denied, the target runs at a higher integrity level, so this returns `true`.
fn is_process_elevated(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == unsafe { GetCurrentProcessId() } {
        return is_current_process_elevated();
    }
    let self_elevated = is_current_process_elevated();
    let access_denied_hr = ERROR_ACCESS_DENIED.to_hresult();

    let process = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => OwnedHandle(handle),
        Err(err) => {
            return !self_elevated && err.code() == access_denied_hr;
        }
    };

    let mut token = HANDLE::default();
    if let Err(err) = unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } {
        return !self_elevated && err.code() == access_denied_hr;
    }
    let _token_guard = OwnedHandle(token);
    query_token_elevated(token).unwrap_or(false)
}

fn query_token_elevated(token: HANDLE) -> Option<bool> {
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast::<std::ffi::c_void>()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .ok()?;
    }
    Some(elevation.TokenIsElevated != 0)
}

/// Queries the process executable image filename (e.g. `notepad.exe`) for
/// `pid`.
fn query_process_image_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let _guard = OwnedHandle(process);

    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    let basename = std::path::Path::new(&full)
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)?;
    (!basename.is_empty()).then_some(basename)
}

/// For UWP windows hosted inside `ApplicationFrameHost.exe`, resolves the real
/// child `CoreWindow` PID so elevation checks see the actual app executable.
fn resolve_uwp_child_pid(root: HWND, host_pid: u32) -> Option<u32> {
    struct SearchState {
        host_pid: u32,
        found_pid: Option<u32>,
    }

    unsafe extern "system" fn enum_proc(child: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: the callback only reads the plain-old-data state pointer
        // passed by `EnumChildWindows` and queries window handles.
        unsafe {
            let state = &mut *(lparam.0 as *mut SearchState);
            let mut child_pid = 0u32;
            GetWindowThreadProcessId(child, Some(&mut child_pid));
            if child_pid != 0 && child_pid != state.host_pid {
                state.found_pid = Some(child_pid);
                return BOOL(0);
            }
            BOOL(1)
        }
    }

    let mut state = SearchState {
        host_pid,
        found_pid: None,
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(root),
            Some(enum_proc),
            LPARAM(&mut state as *mut SearchState as isize),
        );
    }
    state.found_pid
}

/// Returns whether the current foreground window belongs to an elevated
/// process.
fn foreground_elevated() -> bool {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_invalid() {
        return false;
    }
    let root = unsafe { GetAncestor(foreground, GA_ROOT) };
    let hwnd = if root.is_invalid() { foreground } else { root };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return false;
    }
    if let Some(image) = query_process_image_name(pid)
        && image.eq_ignore_ascii_case("ApplicationFrameHost.exe")
        && let Some(child_pid) = resolve_uwp_child_pid(hwnd, pid)
    {
        return is_process_elevated(child_pid);
    }
    is_process_elevated(pid)
}

/// Elevated-foreground handling: copy the text to the clipboard when it is
/// safe so the user can paste it manually; otherwise report the block.
fn elevated_block(text: &str) -> String {
    match clipboard::backup_clipboard() {
        ClipboardBackupOutcome::BackedUp(backup) => {
            if clipboard::write_text_excluding_history(text, &backup).is_ok() {
                ELEVATED_COPIED.into()
            } else {
                BLOCKED.into()
            }
        }
        _ => BLOCKED.into(),
    }
}

/// Waits for the focused control's text to change after `Ctrl+V` and reports
/// what was observed. Returns the consumption verdict and whether the
/// clipboard sequence number changed during the confirmation window.
fn confirm_consumption(
    text: &str,
    before_text: Option<&str>,
    expected_sequence: u32,
) -> (Consumption, bool) {
    std::thread::sleep(PASTE_MIN_SETTLE);
    if clipboard::clipboard_sequence_number() != expected_sequence {
        return (Consumption::Unverifiable, true);
    }
    let Some(before) = before_text else {
        return (Consumption::Unverifiable, false);
    };

    let mut saw_changed_text = false;
    let mut saw_unchanged_snapshot = false;
    for attempt in 0..PASTE_CONFIRM_MAX_POLLS {
        if let Some(after) = focused_text() {
            if after != before {
                saw_changed_text = true;
                break;
            }
            saw_unchanged_snapshot = true;
        }
        if clipboard::clipboard_sequence_number() != expected_sequence {
            return (Consumption::Unverifiable, true);
        }
        if attempt + 1 < PASTE_CONFIRM_MAX_POLLS {
            std::thread::sleep(PASTE_CONFIRM_POLL_STEP);
        }
    }
    let sequence_changed = clipboard::clipboard_sequence_number() != expected_sequence;
    (
        classify_consumption(before, saw_changed_text, saw_unchanged_snapshot, text),
        sequence_changed,
    )
}

fn insert(target: &str, text: &str) -> Result<(), String> {
    if !focused(target) {
        return Err(FIELD_CHANGED.into());
    }
    if !wait_for_modifiers() {
        return Err(KEYS_HELD.into());
    }
    if is_blocked_by_uipi(foreground_elevated(), is_current_process_elevated()) {
        return Err(elevated_block(text));
    }
    // Re-check the target right before mutating the clipboard.
    if !focused(target) {
        return Err(FIELD_CHANGED.into());
    }

    let backup_outcome = clipboard::backup_clipboard();
    let (route, backup) = route_after_backup(&backup_outcome);
    let Some(backup) = backup else {
        debug_assert_eq!(route, InsertionRoute::TypeUnicode);
        tracing::debug!("Clipboard is unsafe to overwrite; typing text directly");
        return type_unicode(text);
    };

    let before_text = focused_text();
    let sequence = match clipboard::write_text_excluding_history(text, backup) {
        Ok(sequence) => sequence,
        Err(err) => {
            tracing::warn!(error = %err, "Failed to write dictation to the clipboard");
            return type_unicode(text);
        }
    };

    if let Err(err) = send_ctrl_v() {
        // The dictation is already on the clipboard; leave it there so the
        // user can paste manually instead of restoring the old clipboard.
        tracing::warn!(error = %err, "Sending Ctrl+V failed");
        return Err(NOT_CONSUMED_COPIED.into());
    }

    let (consumption, sequence_changed) =
        confirm_consumption(text, before_text.as_deref(), sequence);

    match paste_verdict(consumption, sequence_changed) {
        PasteVerdict::OkRestore => {
            if clipboard::restore_clipboard_if_unchanged(backup, sequence)
                != ClipboardRestoreOutcome::Restored
            {
                tracing::warn!("Paste completed, but restoring the prior clipboard failed");
            }
            Ok(())
        }
        PasteVerdict::OkNoRestore => Ok(()),
        PasteVerdict::NotConsumedCopied => Err(NOT_CONSUMED_COPIED.into()),
        PasteVerdict::NotConsumed => Err(NOT_CONSUMED.into()),
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, VK_RETURN};

    use super::clipboard::ClipboardBackupOutcome;
    use super::{
        Com, Consumption, InsertionRoute, PasteVerdict, classify_consumption, paste_verdict,
        route_after_backup, unicode_inputs,
    };

    #[test]
    fn com_keeps_an_apartment_mode_that_was_already_set() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .unwrap();
        let first = Com::initialize();
        let second = Com::initialize();
        unsafe { CoUninitialize() };
        assert!(!first.unwrap().initialized);
        assert!(!second.unwrap().initialized);
    }

    #[test]
    fn com_releases_only_what_it_initialized() {
        std::thread::spawn(|| {
            let first = Com::initialize().unwrap();
            let second = Com::initialize().unwrap();
            assert!(first.initialized);
            assert!(second.initialized);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn consumption_requires_a_text_change_or_an_unchanged_snapshot_without_the_text() {
        assert_eq!(
            classify_consumption("before", true, false, "hello"),
            Consumption::Confirmed
        );
        assert_eq!(
            classify_consumption("before", false, true, "hello"),
            Consumption::NotConsumed
        );
        // The dictation was already in the control before the paste; an
        // unchanged snapshot cannot prove anything.
        assert_eq!(
            classify_consumption("say hello now", false, true, "hello"),
            Consumption::Unverifiable
        );
        // No readable snapshot at all.
        assert_eq!(
            classify_consumption("before", false, false, "hello"),
            Consumption::Unverifiable
        );
    }

    #[test]
    fn paste_verdict_restores_only_when_the_paste_stayed_on_the_clipboard() {
        assert_eq!(
            paste_verdict(Consumption::Confirmed, false),
            PasteVerdict::OkRestore
        );
        assert_eq!(
            paste_verdict(Consumption::Unverifiable, false),
            PasteVerdict::OkRestore
        );
        assert_eq!(
            paste_verdict(Consumption::Confirmed, true),
            PasteVerdict::OkNoRestore
        );
        assert_eq!(
            paste_verdict(Consumption::NotConsumed, false),
            PasteVerdict::NotConsumedCopied
        );
        assert_eq!(
            paste_verdict(Consumption::NotConsumed, true),
            PasteVerdict::NotConsumed
        );
    }

    #[test]
    fn unsafe_or_unopenable_clipboard_routes_to_unicode_typing() {
        let backed_up = ClipboardBackupOutcome::BackedUp(Default::default());
        let (route, backup) = route_after_backup(&backed_up);
        assert_eq!(route, InsertionRoute::PasteViaClipboard);
        assert!(backup.is_some());

        let unsafe_to_overwrite = ClipboardBackupOutcome::UnsafeToOverwrite;
        let (route, backup) = route_after_backup(&unsafe_to_overwrite);
        assert_eq!(route, InsertionRoute::TypeUnicode);
        assert!(backup.is_none());

        let open_failed = ClipboardBackupOutcome::OpenFailed("locked".into());
        let (route, backup) = route_after_backup(&open_failed);
        assert_eq!(route, InsertionRoute::TypeUnicode);
        assert!(backup.is_none());
    }

    fn key_at(inputs: &[INPUT], index: usize) -> (u16, u16) {
        // SAFETY: `keyboard_input` fully initializes the `ki` union field.
        let key = unsafe { inputs[index].Anonymous.ki };
        (key.wVk.0, key.wScan)
    }

    fn scan_at(inputs: &[INPUT], index: usize) -> (u16, usize) {
        // SAFETY: `keyboard_input` fully initializes the `ki` union field.
        let key = unsafe { inputs[index].Anonymous.ki };
        (key.wScan, key.dwExtraInfo)
    }

    #[test]
    fn unicode_plan_types_newlines_as_enter_and_skips_carriage_returns() {
        let inputs = unicode_inputs("a\r\nb");
        assert_eq!(inputs.len(), 6);
        // 'a' down/up
        assert_eq!(key_at(&inputs, 0), (0, u16::from(b'a')));
        assert_eq!(key_at(&inputs, 1), (0, u16::from(b'a')));
        // '\r\n' collapses into one Enter
        assert_eq!(key_at(&inputs, 2), (VK_RETURN.0, 0));
        assert_eq!(key_at(&inputs, 3), (VK_RETURN.0, 0));
        // 'b' down/up
        assert_eq!(key_at(&inputs, 4), (0, u16::from(b'b')));
        assert_eq!(key_at(&inputs, 5), (0, u16::from(b'b')));

        // A lone '\r' is also an Enter.
        let inputs = unicode_inputs("\r");
        assert_eq!(inputs.len(), 2);
        assert_eq!(key_at(&inputs, 0), (VK_RETURN.0, 0));

        // Empty text produces no events.
        assert!(unicode_inputs("").is_empty());
    }

    #[test]
    fn unicode_plan_splits_surrogate_pairs_and_tags_synthetic_input() {
        let inputs = unicode_inputs("𐐷");
        assert_eq!(inputs.len(), 4);
        let (scan, extra) = scan_at(&inputs, 0);
        assert_eq!(scan, 0xD801);
        assert_eq!(extra, super::SYNTHETIC_INPUT_EXTRA_INFO);
        assert_eq!(scan_at(&inputs, 1).0, 0xD801);
        assert_eq!(scan_at(&inputs, 2).0, 0xDC37);
        assert_eq!(scan_at(&inputs, 3).0, 0xDC37);
    }
}
