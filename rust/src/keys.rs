use serde_json::Value;
#[cfg(windows)]
use std::collections::HashMap;
#[cfg(windows)]
use std::sync::mpsc::{Receiver, Sender, channel};
#[cfg(windows)]
use std::time::Duration;
#[cfg(windows)]
use windows::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

const ACTIONS: [&str; 6] = [
    "next",
    "previous",
    "play_pause",
    "stop",
    "backward",
    "forward",
];
const STEPS: [u64; 6] = [5, 10, 15, 20, 30, 60];

#[cfg(unix)]
#[path = "keys_unix.rs"]
mod unix;
#[cfg(unix)]
pub use unix::{run, start};

fn text_navigation(key: u64, modifiers: u64) -> bool {
    // Keep cursor movement, word navigation and selection available in every editor.
    // The settings format stores Alt as bit 0 and Win/Command as bit 3.
    matches!(key, 0x25..=0x28) && modifiers & 0b1001 == 0
}

pub fn load() -> Value {
    let mut bindings = crate::settings::get("hotkeys");
    if !bindings.is_object() {
        bindings = serde_json::json!({});
    }
    for action in ACTIONS {
        let item = &bindings[action];
        if text_navigation(
            item["vk"].as_u64().unwrap_or_default(),
            item["modifiers"].as_u64().unwrap_or_default(),
        ) {
            bindings[action] = Value::Null;
        }
    }
    if !bindings["seek_step"]
        .as_u64()
        .is_some_and(|s| STEPS.contains(&s))
    {
        bindings["seek_step"] = 10.into();
    }
    bindings
}

pub fn validate(bindings: &Value) -> Result<(), String> {
    if let Some(step) = bindings.get("seek_step")
        && !step.as_u64().is_some_and(|s| STEPS.contains(&s))
    {
        return Err("Выберите шаг перемотки из списка".into());
    }
    let mut keys = std::collections::HashSet::new();
    for action in ACTIONS {
        let item = &bindings[action];
        if item.is_null() {
            continue;
        }
        let key = item["vk"]
            .as_u64()
            .filter(|n| (8..=254).contains(n) && !matches!(n,16..=18|27|91|92|160..=165))
            .ok_or("Недопустимая клавиша")?;
        let modifiers = item["modifiers"]
            .as_u64()
            .filter(|n| *n <= 15)
            .ok_or("Некорректное сочетание")?;
        if text_navigation(key, modifiers) {
            return Err(
                "Для стрелок добавьте Alt или Win. Обычные стрелки нужны для работы с текстом."
                    .into(),
            );
        }
        #[cfg(unix)]
        if unix::hotkey(key as u32, modifiers as u32).is_none() {
            return Err("Эта клавиша недоступна на вашей системе".into());
        }
        if !keys.insert((key, modifiers)) {
            return Err("Клавиша уже используется".into());
        }
    }
    Ok(())
}

fn desired(config: &Value, index: usize) -> Option<(u32, u32)> {
    let action = ACTIONS[index];
    if matches!(action, "forward" | "backward") && config["seek"] != true {
        return None;
    }
    let value = &config["keys"][action];
    if let Some(vk) = value["vk"].as_u64() {
        Some((
            vk as u32,
            value["modifiers"].as_u64().unwrap_or_default() as u32,
        ))
    } else if index < 2 && config["media"] == true {
        Some((0xb0 + index as u32, 0))
    } else {
        None
    }
}

#[cfg(windows)]
pub fn start() -> (Sender<Value>, Receiver<String>) {
    let (writer, reader) = channel::<Value>();
    let (keys, events) = channel();
    std::thread::spawn(move || {
        let mut active = HashMap::new();
        let mut msg = MSG::default();
        loop {
            match reader.recv_timeout(Duration::from_millis(40)) {
                Ok(config) => {
                    for (i, action) in ACTIONS.iter().enumerate() {
                        let id = 0x5a10 + i as i32;
                        let desired = desired(&config, i);
                        if active.get(&id) == desired.as_ref() {
                            continue;
                        }
                        if active.remove(&id).is_some() {
                            let _ = unsafe { UnregisterHotKey(None, id) };
                        }
                        if let Some((vk, modifiers)) = desired {
                            let result = unsafe {
                                RegisterHotKey(
                                    None,
                                    id,
                                    HOT_KEY_MODIFIERS(modifiers) | MOD_NOREPEAT,
                                    vk,
                                )
                            };
                            if result.is_ok() {
                                active.insert(id, (vk, modifiers));
                            } else {
                                let _ = keys.send(format!("error:{action}"));
                            }
                        }
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
            while unsafe { PeekMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }.as_bool()
            {
                if let Some(action) = ACTIONS.get(msg.wParam.0.saturating_sub(0x5a10)) {
                    let _ = keys.send(action.to_string());
                }
            }
        }
        for id in active.keys() {
            let _ = unsafe { UnregisterHotKey(None, *id) };
        }
    });
    (writer, events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arrows_reserved_for_editing_and_seek_bindings_checked() {
        for vk in 37..=40 {
            for modifiers in [0, 2, 4, 6] {
                assert!(validate(&json!({"next":{"vk":vk,"modifiers":modifiers}})).is_err());
                assert!(validate(&json!({"forward":{"vk":vk,"modifiers":modifiers}})).is_err());
            }
        }
        let mut bindings = json!({
            "forward":{"vk":39,"modifiers":1},
            "backward":{"vk":37,"modifiers":1},
            "seek_step":15
        });
        assert!(validate(&bindings).is_ok());
        bindings["seek_step"] = json!(0);
        assert!(validate(&bindings).is_err());
        bindings["seek_step"] = json!(30);
        bindings["next"] = bindings["forward"].clone();
        assert!(validate(&bindings).is_err());
    }

    #[test]
    fn seek_shortcuts_only_registered_for_seekable_tracks() {
        let mut config = json!({"keys":{"forward":{"vk":39,"modifiers":1}}, "seek":false});
        assert_eq!(desired(&config, 5), None);
        config["seek"] = json!(true);
        assert_eq!(desired(&config, 5), Some((39, 1)));
        assert_eq!(desired(&config, 0), None);
        config["media"] = json!(true);
        assert_eq!(desired(&config, 0), Some((0xb0, 0)));
        assert_eq!(desired(&config, 1), Some((0xb1, 0)));
    }
}
