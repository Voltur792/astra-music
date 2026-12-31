use serde_json::{Value, json};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static ACTIVE: Mutex<Option<Selection>> = Mutex::new(None);

struct Selection {
    id: String,
    child: Child,
    started: Instant,
}

impl Drop for Selection {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub fn cancel() {
    ACTIVE.lock().unwrap().take();
}

fn valid_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn start() -> Option<Selection> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).ok()?;
    let id = bytes.iter().map(|b| format!("{b:02x}")).collect();
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new(std::env::current_exe().ok()?);
        command.arg("--screen-color").creation_flags(0x08000000);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("/usr/bin/osascript");
        command.args(["-e", "choose color"]);
        command
    };
    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command = Command::new("zenity");
        command.arg("--color-selection");
        command
    };
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    Some(Selection {
        id,
        child,
        started: Instant::now(),
    })
}

fn parse_color(output: &str) -> Option<String> {
    let value = output.trim();
    if valid_color(value) {
        return Some(value.to_ascii_lowercase());
    }
    // GTK returns rgb(0,128,255), AppleScript returns 16-bit decimal components.
    let rgb = value.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')'));
    let components = rgb
        .unwrap_or(value)
        .split(',')
        .map(|s| s.trim().parse::<u16>().ok())
        .collect::<Option<Vec<_>>>()?;
    let [red, green, blue] = components.as_slice() else {
        return None;
    };
    let convert = |n: u16| {
        if rgb.is_some() {
            u8::try_from(n).ok()
        } else {
            Some(((u32::from(n) + 128) / 257) as u8)
        }
    };
    Some(format!(
        "#{:02x}{:02x}{:02x}",
        convert(*red)?,
        convert(*green)?,
        convert(*blue)?
    ))
}

pub fn request(args: &Value) -> Value {
    let failure = || json!({"error":"Не удалось открыть пипетку. Выберите цвет в палитре."});
    let mut active = ACTIVE.lock().unwrap();
    let action = args["action"].as_str().unwrap_or_default();
    if action == "start" {
        if args["mode"] != "screen" || !args["initial"].as_str().is_some_and(valid_color) {
            return json!({"error":"Некорректные параметры выбора цвета."});
        }
        active.take();
        *active = start();
    }
    let Some(selection) = active.as_mut() else {
        return if action == "start" {
            failure()
        } else {
            json!({"cancelled":true})
        };
    };
    if action != "start" && args["session"] != selection.id {
        return json!({"cancelled":true});
    }
    if action == "cancel" || selection.started.elapsed() > Duration::from_secs(65) {
        active.take();
        return json!({"cancelled":true});
    }
    if !matches!(action, "start" | "poll") {
        return json!({"error":"Неизвестная команда пипетки."});
    }
    match selection.child.try_wait() {
        Ok(None) => json!({"pending":true,"session":selection.id}),
        Ok(Some(status)) => {
            let mut finished = active.take().unwrap();
            if !status.success() {
                return if status.code() == Some(1) {
                    json!({"cancelled":true})
                } else {
                    failure()
                };
            }
            let mut output = String::new();
            if finished
                .child
                .stdout
                .take()
                .unwrap()
                .take(128)
                .read_to_string(&mut output)
                .is_err()
            {
                return failure();
            }
            if output.trim().is_empty() {
                return json!({"cancelled":true});
            }
            parse_color(&output).map_or_else(failure, |color| json!({"color":color}))
        }
        Err(_) => {
            active.take();
            failure()
        }
    }
}

#[cfg(windows)]
mod native {
    use std::cell::Cell;
    use std::time::{Duration, Instant};
    use windows::Win32::{
        Foundation::{LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{GetDC, GetPixel, ReleaseDC},
        UI::{
            HiDpi::*,
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE},
            WindowsAndMessaging::*,
        },
    };

    #[derive(Clone, Copy, PartialEq)]
    enum Click {
        Waiting,
        Left(POINT),
        Right,
        Selected(POINT),
        Cancelled,
    }

    thread_local! {
        static CLICK: Cell<Click> = const { Cell::new(Click::Waiting) };
    }

    fn next_click(current: Click, message: u32, point: POINT) -> Option<Click> {
        match (current, message) {
            (Click::Waiting, WM_LBUTTONDOWN) => Some(Click::Left(point)),
            (Click::Waiting, WM_RBUTTONDOWN) => Some(Click::Right),
            (Click::Left(p), WM_LBUTTONUP) => Some(Click::Selected(p)),
            (Click::Right, WM_RBUTTONUP) => Some(Click::Cancelled),
            _ => None,
        }
    }

    unsafe extern "system" fn mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32
            && matches!(
                wp.0 as u32,
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
            )
        {
            // WH_MOUSE_LL supplies a valid MSLLHOOKSTRUCT only during this callback.
            let point = unsafe { (*(lp.0 as *const MSLLHOOKSTRUCT)).pt };
            if let Some(next) = next_click(CLICK.get(), wp.0 as u32, point) {
                CLICK.set(next);
                return LRESULT(1);
            }
        }
        unsafe { CallNextHookEx(None, code, wp, lp) }
    }

    fn pixel(point: POINT) -> Option<String> {
        let dc = unsafe { GetDC(None) };
        if dc.0 == 0 {
            return None;
        }
        let color = unsafe { GetPixel(dc, point.x, point.y) }.0;
        unsafe {
            ReleaseDC(None, dc);
        }
        (color != u32::MAX).then(|| {
            format!(
                "#{:02x}{:02x}{:02x}",
                color & 255,
                (color >> 8) & 255,
                (color >> 16) & 255
            )
        })
    }

    pub fn run() -> i32 {
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let Ok(hook) = (unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), None, 0) }) else {
            return 2;
        };
        let mut message = MSG::default();
        let start = Instant::now();
        let result = loop {
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {}
            match CLICK.get() {
                Click::Selected(point) => {
                    break pixel(point).map_or(2, |color| {
                        println!("{color}");
                        0
                    });
                }
                Click::Cancelled => break 1,
                _ => {}
            }
            if start.elapsed() > Duration::from_secs(60)
                || unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } < 0
            {
                break 1;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let _ = unsafe { UnhookWindowsHookEx(hook) };
        result
    }

    #[cfg(test)]
    #[test]
    fn only_a_complete_click_selects_the_pressed_point() {
        let point = POINT { x: -12, y: 29 };
        assert!(next_click(Click::Waiting, WM_LBUTTONUP, point).is_none());
        let down = next_click(Click::Waiting, WM_LBUTTONDOWN, point).unwrap();
        assert!(next_click(down, WM_LBUTTONUP, POINT::default()) == Some(Click::Selected(point)));
        assert!(next_click(Click::Right, WM_RBUTTONUP, point) == Some(Click::Cancelled));
    }
}

pub fn run() -> i32 {
    #[cfg(windows)]
    {
        native::run()
    }
    #[cfg(not(windows))]
    {
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_valid_color_components() {
        assert_eq!(parse_color("#12Fa09\n").as_deref(), Some("#12fa09"));
        assert_eq!(parse_color("rgb(255, 0, 128)").as_deref(), Some("#ff0080"));
        assert_eq!(parse_color("65535, 0, 32768").as_deref(), Some("#ff0080"));
        for invalid in ["#ffzz99", "#abc", "rgb(0,256,2)", "0,1", "65536,0,0"] {
            assert!(parse_color(invalid).is_none());
        }
    }

    #[test]
    fn rejects_invalid_requests_without_launching_picker() {
        assert!(
            request(&json!({"action":"start","mode":"screen","initial":"invalid"}))["error"]
                .is_string()
        );
        assert_eq!(
            request(&json!({"action":"poll","session":"unknown"}))["cancelled"],
            true
        );
    }
}
