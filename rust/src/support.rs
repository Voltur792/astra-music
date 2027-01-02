use std::path::{Path, PathBuf};

pub(crate) fn report_url(version: Option<&str>) -> url::Url {
    let mut url = url::Url::parse("https://github.com/Voltur792/astra-music/issues/new").unwrap();
    let host = host_executable();
    let steam = std::env::var("SteamAppId")
        .ok()
        .and_then(|id| id.parse::<u32>().ok())
        .is_some_and(|id| id != 0);
    let distribution = distribution(host.as_deref(), steam);
    url.query_pairs_mut()
        .append_pair("template", "bug_report.yml")
        .append_pair(
            "os",
            &format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        )
        .append_pair("plugin-version", env!("CARGO_PKG_VERSION"))
        .append_pair("astra-distribution", distribution);
    if let Some(version) = version.filter(|s| !s.is_empty()) {
        url.query_pairs_mut().append_pair("astra-version", version);
    }
    url
}

fn distribution(host: Option<&Path>, steam: bool) -> &'static str {
    let Some(host) = host else {
        return if steam {
            "Steam"
        } else {
            "Не определено"
        };
    };
    let name = host
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !name.eq_ignore_ascii_case("astra.exe") && !name.eq_ignore_ascii_case("astra") {
        return "Не определено";
    }
    // Steam libraries can be on any drive. Match directory names, never user names.
    let parts = host.iter();
    let in_library = parts.clone().zip(parts.skip(1)).any(|(parent, dir)| {
        parent.eq_ignore_ascii_case("steamapps") && dir.eq_ignore_ascii_case("common")
    });
    if steam || in_library {
        "Steam"
    } else {
        "Обычная версия"
    }
}

#[cfg(windows)]
fn host_executable() -> Option<PathBuf> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::Win32::System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    };
    use windows::core::PWSTR;

    // Both handles are owned here and closed on every return path.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let _snapshot = OwnedHandle::from_raw_handle(snapshot.0 as _);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        Process32FirstW(snapshot, &mut entry).ok()?;
        while entry.th32ProcessID != std::process::id() {
            Process32NextW(snapshot, &mut entry).ok()?;
        }
        let process = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            entry.th32ParentProcessID,
        )
        .ok()?;
        let _process = OwnedHandle::from_raw_handle(process.0 as _);
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
        Some(PathBuf::from(
            String::from_utf16(&path[..len as usize]).ok()?,
        ))
    }
}

#[cfg(target_os = "linux")]
fn host_executable() -> Option<PathBuf> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let pid = status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))?
        .trim();
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn host_executable() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_installation_independently_of_version() {
        for (path, expected) in [
            ("D:/Library/SteamApps/common/Astra/Astra.exe", "Steam"),
            ("/home/user/steamapps/common/Astra/astra", "Steam"),
            (
                "C:/Users/Steam/AppData/Local/Programs/Astra/Astra.exe",
                "Обычная версия",
            ),
            ("D:/other/launcher.exe", "Не определено"),
        ] {
            assert_eq!(distribution(Some(Path::new(path)), false), expected);
        }
        assert_eq!(distribution(None, false), "Не определено");
        assert_eq!(distribution(None, true), "Steam");
    }

    #[test]
    fn reports_only_the_label_even_if_daemon_info_is_unavailable() {
        let url = report_url(Some("0.2.10"));
        let fields: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(fields["astra-version"], "0.2.10");
        assert!(matches!(
            fields["astra-distribution"].as_ref(),
            "Steam" | "Обычная версия" | "Не определено"
        ));
        let fallback = report_url(None);
        assert!(
            fallback
                .query_pairs()
                .any(|(key, _)| key == "astra-distribution")
        );
    }
}
