use super::{ACTIONS, desired};
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{BufRead, Write},
    process::{Command, Stdio},
    sync::mpsc::{Receiver, Sender, channel},
    time::{Duration, Instant},
};

pub(super) fn hotkey(vk: u32, flags: u32) -> Option<HotKey> {
    let code = match vk {
        8 => Code::Backspace,
        9 => Code::Tab,
        13 => Code::Enter,
        32 => Code::Space,
        33 => Code::PageUp,
        34 => Code::PageDown,
        35 => Code::End,
        36 => Code::Home,
        37 => Code::ArrowLeft,
        38 => Code::ArrowUp,
        39 => Code::ArrowRight,
        40 => Code::ArrowDown,
        45 => Code::Insert,
        46 => Code::Delete,
        48..=57 => format!("Digit{}", vk - 48).parse().ok()?,
        65..=90 => format!("Key{}", char::from_u32(vk)?).parse().ok()?,
        96..=105 => format!("Numpad{}", vk - 96).parse().ok()?,
        112..=135 => format!("F{}", vk - 111).parse().ok()?,
        176 => Code::MediaTrackNext,
        177 => Code::MediaTrackPrevious,
        178 => Code::MediaStop,
        179 => Code::MediaPlayPause,
        _ => return None,
    };
    let mut modifiers = Modifiers::empty();
    for (flag, modifier) in [
        (1, Modifiers::ALT),
        (2, Modifiers::CONTROL),
        (4, Modifiers::SHIFT),
        (8, Modifiers::SUPER),
    ] {
        if flags & flag != 0 {
            modifiers.insert(modifier);
        }
    }
    Some(HotKey::new(Some(modifiers), code))
}

pub fn start() -> (Sender<Value>, Receiver<String>) {
    let (writer, reader) = channel::<Value>();
    let (events, receiver) = channel();
    std::thread::spawn(move || {
        // AppKit requires an event loop on the main thread. A helper process
        // keeps that loop separate from the SDK and the other native windows.
        let mut helper = None;
        for config in reader {
            if helper.is_none() && !(0..ACTIONS.len()).any(|i| desired(&config, i).is_some()) {
                continue;
            }
            if helper.is_none() {
                helper = launch(events.clone()).ok();
            }
            if !helper
                .as_mut()
                .is_some_and(|input| writeln!(input, "{config}").is_ok())
            {
                helper = None;
                let _ = events.send("error:hotkeys".to_owned());
            }
        }
    });
    (writer, receiver)
}

fn launch(events: Sender<String>) -> std::io::Result<std::process::ChildStdin> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--music-hotkeys")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(output)
            .lines()
            .map_while(Result::ok)
        {
            if events.send(line).is_err() {
                break;
            }
        }
        let _ = child.wait();
    });
    Ok(input)
}

pub fn run() -> i32 {
    use tao::event_loop::EventLoop;
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_none() {
        println!("error:hotkeys");
        return 1;
    }
    let events = EventLoop::new();
    #[cfg(target_os = "linux")]
    crate::wake_gtk(Duration::from_millis(40));
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        let mut events = events;
        events.set_activation_policy(ActivationPolicy::Accessory);
        return listen(events);
    }
    #[cfg(target_os = "linux")]
    listen(events)
}

fn listen(events: tao::event_loop::EventLoop<()>) -> i32 {
    use tao::event_loop::ControlFlow;
    let Ok(manager) = GlobalHotKeyManager::new() else {
        println!("error:hotkeys");
        return 1;
    };
    let (writer, reader) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(config) = serde_json::from_str::<Value>(&line)
                && writer.send(config).is_err()
            {
                break;
            }
        }
    });
    let mut active = HashMap::<usize, HotKey>::new();
    events.run(move |event, _, control| {
        *control = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(40));
        if !matches!(event, tao::event::Event::MainEventsCleared) {
            return;
        }
        match reader.try_recv() {
            Ok(config) => {
                let targets: [_; ACTIONS.len()] = std::array::from_fn(|i| {
                    desired(&config, i).and_then(|(vk, flags)| hotkey(vk, flags))
                });
                active.retain(|i, key| {
                    if targets[*i] == Some(*key) {
                        true
                    } else {
                        let _ = manager.unregister(*key);
                        false
                    }
                });
                for (i, target) in targets.into_iter().enumerate() {
                    if let Some(key) = target
                        && !active.contains_key(&i)
                    {
                        if manager.register(key).is_ok() {
                            active.insert(i, key);
                        } else {
                            println!("error:{}", ACTIONS[i]);
                        }
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                *control = ControlFlow::Exit;
                return;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.state == HotKeyState::Pressed
                && let Some((i, _)) = active.iter().find(|(_, key)| key.id() == event.id)
            {
                println!("{}", ACTIONS[*i]);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_shortcuts_map_to_native_codes() {
        assert_eq!(hotkey(39, 1).unwrap().key, Code::ArrowRight);
        assert_eq!(hotkey(37, 8).unwrap().mods, Modifiers::SUPER);
        assert_eq!(hotkey(117, 0).unwrap().key, Code::F6);
        assert_eq!(hotkey(176, 0).unwrap().key, Code::MediaTrackNext);
        assert!(hotkey(0, 0).is_none());
    }
}
