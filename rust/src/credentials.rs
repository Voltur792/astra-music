use crate::{
    Player,
    commands::{Token, service},
    settings,
    yandex::data_dir,
};
use astra_plugin_sdk::prelude::*;
use std::time::Duration;

fn validate_token(input: &str) -> Result<&str, ToolError> {
    let token = input.trim();
    if token.is_empty() || token.len() > 4096 || token.chars().any(char::is_control) {
        return Err(ToolError::BadArguments("Неверный токен".into()));
    }
    Ok(token)
}

pub(crate) fn vk_account(token: &str) -> Result<u64, String> {
    let error = || "Не удалось проверить токен VK API".to_owned();
    let result = reqwest::blocking::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| error())?
        .post("https://api.vk.com/method/users.get")
        .form(&[("access_token", token), ("v", "5.236")])
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json::<serde_json::Value>())
        .map_err(|_| error())?;
    result["response"][0]["id"]
        .as_u64()
        .filter(|id| *id != 0)
        .ok_or_else(error)
}

impl Player {
    pub(crate) async fn save_credential(&self, args: Token) -> Result<String, ToolError> {
        let source = service(&args.service)?;
        if source == "spotify" {
            return Err(ToolError::BadArguments(
                "Войдите в Spotify через браузер".into(),
            ));
        }
        let token = validate_token(&args.token)?.to_owned();
        let candidate = token.clone();
        let account = tokio::task::spawn_blocking(move || {
            if source == "vk" {
                vk_account(&candidate).map(|id| json!(id))
            } else {
                crate::yandex::Yandex::from_token(&candidate)?
                    .account_id()
                    .map(|id| json!(id))
            }
        })
        .await
        .map_err(|_| ToolError::Internal("Ошибка проверки подключения".into()))?
        .map_err(ToolError::Unavailable)?;
        let state = self.remote.lock().unwrap();
        if source == "vk" && (state.vk_forgetting || state.vk_login) {
            return Err(ToolError::Unavailable(
                "Дождитесь завершения операции VK".into(),
            ));
        }
        let mut saved = settings::get(source);
        if !saved.is_object() {
            saved = json!({});
        }
        saved["token"] = json!(token);
        if source == "vk" {
            saved["api_user_id"] = account;
        }
        settings::put(source, saved).map_err(ToolError::Unavailable)?;
        drop(state);
        self.refresh_connection(source);
        Ok(json!({"success":true,"configured":true,"service":source,
            "browser_login_required":source == "vk" && !crate::vk::Vk::has_session()})
        .to_string())
    }

    pub(crate) async fn remove_credential(
        &self,
        ctx: &PluginContext,
        source: &str,
    ) -> Result<String, ToolError> {
        if source == "spotify" {
            self.spotify_close(true).await?;
        } else if source == "vk" {
            {
                let mut state = self.remote.lock().unwrap();
                if state.vk_login || state.vk_forgetting {
                    return Err(ToolError::Unavailable(
                        "Сначала закройте окно входа VK".into(),
                    ));
                }
                state.vk_forgetting = true;
                self.end_vk(&mut state, "Войдите через VK");
                state.connections.disconnect_vk();
                state.vk_catalog.clear();
                state.vk_preview.clear();
                state.invalidate_catalog();
            }
            let player = self.clone();
            tokio::task::spawn_blocking(move || {
                let result = forget_vk();
                player.remote.lock().unwrap().vk_forgetting = false;
                result
            })
            .await
            .map_err(|_| ToolError::Internal("Ошибка удаления профиля VK".into()))?
            .map_err(ToolError::Unavailable)?;
        } else {
            self.disconnect_yandex(ctx).await?;
        }
        if source != "spotify" {
            self.clear_resume(source)?;
        }
        Ok(json!({"success":true,"configured":false,"service":source}).to_string())
    }
}

pub(crate) fn check_profile(profile: &std::path::Path) -> Result<bool, String> {
    let metadata = match profile.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        result => result.map_err(|_| "Не удалось проверить профиль браузера")?,
    };
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    if !metadata.is_dir() || metadata.is_symlink() || reparse {
        return Err("Не удалось безопасно очистить профиль браузера".into());
    }
    Ok(true)
}

fn forget_vk() -> Result<(), String> {
    let _lock = crate::vk_login::lock_profile()?;
    let dir = data_dir()?;
    let profile = dir.join("vk-browser-profile");
    check_profile(&profile)?;
    settings::put("vk", serde_json::Value::Null)?;
    for name in ["vk-session-v3.json", "vk-session-v3.new", "vk-cookies.json"] {
        remove_if_present(std::fs::remove_file(dir.join(name)))?;
    }
    #[cfg(target_os = "macos")]
    crate::vk_login::clear_browser_profile()?;
    remove_if_present(std::fs::remove_dir_all(profile))
}

fn remove_if_present(result: std::io::Result<()>) -> Result<(), String> {
    match result {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("Не удалось удалить сохранённый вход VK".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_tokens_without_echoing_secrets() {
        for token in ["", "  ", "secret\nvalue", "a\0b"] {
            let error = validate_token(token).unwrap_err().to_string();
            assert!(!error.contains("secret"));
        }
        assert_eq!(validate_token(" test ").unwrap(), "test");
    }
}
