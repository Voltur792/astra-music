use serde_json::{Value, json};
use std::sync::Mutex;
static LOCK: Mutex<()> = Mutex::new(());

pub fn selection() -> Option<crate::Track> {
    let path = crate::yandex::data_dir()
        .ok()?
        .join("playback-selection.json");
    let track: crate::Track = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if matches!(track.service, crate::Service::Yandex | crate::Service::Vk)
        && !track.track_id.is_empty()
        && !track.title.is_empty()
    {
        Some(track)
    } else {
        None
    }
}

pub fn remember(track: &crate::Track) {
    let Ok(dir) = crate::yandex::data_dir() else {
        return;
    };
    let path = dir.join("playback-selection.json");
    let tmp = path.with_extension("v3.tmp");
    let value = json!({"service":track.service,"title":track.title,"artist":track.artist,"track_id":track.track_id,"cover_url":track.item().artwork_url,"extra":track.extra,"duration_seconds":track.duration_seconds});
    let _ = std::fs::write(&tmp, value.to_string()).and_then(|_| std::fs::rename(tmp, path));
}

fn read() -> Result<Value, String> {
    let path = crate::yandex::data_dir()?.join("settings.json");
    if !path.exists() {
        return Ok(json!({}));
    }
    let bytes = std::fs::read(path).map_err(|_| "Не удалось прочитать настройки")?;
    serde_json::from_slice(&bytes).map_err(|_| "Ошибка формата настроек".into())
}

pub fn get(key: &str) -> Value {
    read()
        .ok()
        .and_then(|v| v.get(key).cloned())
        .unwrap_or_default()
}

pub fn put(key: &str, value: Value) -> Result<(), String> {
    let _guard = LOCK.lock().unwrap();
    let mut settings = read()?;
    let path = crate::yandex::data_dir()?.join("settings.json");
    if !settings.is_object() {
        return Err("Ошибка формата настроек".into());
    }
    if value.is_null() {
        settings.as_object_mut().unwrap().remove(key);
    } else {
        settings[key] = value;
    }
    let temp = path.with_extension("v3.tmp");
    std::fs::write(&temp, settings.to_string())
        .and_then(|_| std::fs::rename(temp, path))
        .map_err(|_| "Не удалось сохранить настройки".into())
}
