use std::time::{Duration, Instant};

use desktop_runtime::{Result as ServiceResult, ServiceError};
use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    System::{Com::*, Ole::*, Variant::VariantToBoolean},
    UI::{Accessibility::*, Input::KeyboardAndMouse::*},
};

use super::{Insertion, NativeInsertion, validate};

const KEYS_RELEASE_WAIT: Duration = Duration::from_secs(2);
const FIELD_CHANGED: &str =
    "The focused text field changed. Copy your last dictation from Settings > Dictation.";
const KEYS_HELD: &str = "Release the shortcut keys before inserting text. Copy your last dictation from Settings > Dictation.";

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

fn insert(target: &str, text: &str) -> Result<(), String> {
    if !focused(target) {
        return Err(FIELD_CHANGED.into());
    }
    let deadline = Instant::now() + KEYS_RELEASE_WAIT;
    while modifiers_held() {
        if Instant::now() >= deadline {
            return Err(KEYS_HELD.into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let inputs: Vec<INPUT> = text
        .encode_utf16()
        .flat_map(|unit| {
            [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP].map(|flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wScan: unit,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            })
        })
        .collect();
    if modifiers_held() {
        return Err(KEYS_HELD.into());
    }
    if !focused(target) {
        return Err(FIELD_CHANGED.into());
    }
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) } as usize;
    match sent {
        0 => Err("Windows blocked the dictation. Elevated apps may block text insertion. Copy your last dictation from Settings > Dictation.".into()),
        sent if sent == inputs.len() => Ok(()),
        _ => Err("Windows could not insert the entire dictation. Check the field before copying your last dictation. Elevated apps may block text insertion.".into()),
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    use super::Com;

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
}
