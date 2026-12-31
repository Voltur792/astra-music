use crate::{Player, Track};
use astra_plugin_sdk::prelude::*;
use serde_json::Value;

#[astra::args]
pub struct Artist {
    pub artist: String,
    #[serde(default)]
    pub limit: usize,
}

#[astra::args]
pub struct SelectionArgs {
    pub track_ids_json: String,
    #[serde(default)]
    pub title: String,
}

#[astra::args]
pub struct Search {
    pub service: String,
    pub query: String,
    #[serde(default)]
    pub limit: usize,
}

#[astra::args]
pub struct Source {
    pub service: String,
}

#[astra::args]
pub struct Playlist {
    #[serde(default)]
    pub service: String,
    #[serde(default)]
    pub playlist_id: String,
    #[serde(default)]
    pub playlist_name: String,
    #[serde(default)]
    pub limit: usize,
}

#[astra::args]
pub struct Song {
    pub service: String,
    #[serde(default)]
    pub track_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
}

#[astra::args]
pub struct Control {
    pub action: String,
    #[serde(default)]
    pub value: f64,
}

#[astra::args]
pub struct Shortcut {
    pub action: String,
    #[serde(default)]
    pub level: Option<u8>,
}

#[astra::args]
pub struct Token {
    pub service: String,
    #[serde(default)]
    pub token: String,
}

#[astra::args]
pub struct Volume {
    pub level: u8,
}

pub fn service(value: &str) -> Result<&'static str, ToolError> {
    Ok(match value.trim().to_lowercase().as_str() {
        "vk" | "вк" | "вконтакте" | "vk music" => "vk",
        "yandex" | "яндекс" | "яндекс музыка" => "yandex",
        "spotify" | "спотифай" => "spotify",
        _ => return Err(ToolError::BadArguments("Укажите музыкальный сервис".into())),
    })
}

pub fn tracks(items: &[Track]) -> String {
    json!({"tracks":items,"count":items.len()}).to_string()
}

impl Player {
    pub async fn list_catalog(&self, source: &str, id: &str) -> Result<Value, ToolError> {
        if source == "spotify" {
            let ticket = self.spotify_browse(
                if id.is_empty() {
                    "music_playlists"
                } else {
                    "music_playlist"
                },
                id.into(),
            );
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(25);
            loop {
                {
                    let state = self.remote.lock().unwrap();
                    if state.browse_id != ticket || tokio::time::Instant::now() > deadline {
                        return Err(ToolError::Unavailable("Запрос завершён".into()));
                    }
                    if let Some(error) = &state.browse_error {
                        return Err(ToolError::Unavailable(error.clone()));
                    }
                    if !state.browsing {
                        return Ok(state.results.clone());
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
        let source = source.to_owned();
        let id = id.to_owned();
        let data = tokio::task::spawn_blocking(move || -> Result<Value, String> {
            if source == "vk" {
                let vk = crate::vk::Vk::connect()?;
                if id.is_empty() {
                    return Ok(json!({"playlists":vk.playlists()?}));
                }
                return Ok(json!({"tracks":vk.playlist(&id)?}));
            }
            let yandex = crate::yandex::Yandex::connect()?;
            if id.is_empty() {
                return Ok(json!({"playlists":yandex.playlists()?}));
            }
            Ok(json!({"tracks":yandex.playlist(&id)?}))
        })
        .await
        .map_err(|e| ToolError::Internal(e.to_string()))?
        .map_err(ToolError::Unavailable)?;
        Ok(data)
    }

    pub async fn resolve_list(&self, args: &Playlist) -> Result<String, ToolError> {
        if !args.playlist_id.is_empty() {
            return Ok(args.playlist_id.clone());
        }
        let data = self.list_catalog(service(&args.service)?, "").await?;
        let rows = data["playlists"]
            .as_array()
            .ok_or_else(|| ToolError::NotFound("Нет плейлистов".into()))?;
        let mut matches = rows.iter().filter(|row| {
            row["title"].as_str().is_some_and(|s| {
                s.trim().to_lowercase() == args.playlist_name.trim().to_lowercase()
            })
        });
        let row = matches
            .next()
            .ok_or_else(|| ToolError::NotFound("Плейлист не найден".into()))?;
        if matches.next().is_some() {
            return Err(ToolError::BadArguments("Уточните ID плейлиста".into()));
        }
        Ok(crate::yandex::text(&row["id"]))
    }
}

pub fn played(result: astra_plugin_sdk::anyhow::Result<MusicPlayed>) -> Result<String, ToolError> {
    let played = result.map_err(|e| ToolError::Unavailable(e.to_string()))?;
    let item = played
        .item
        .ok_or_else(|| ToolError::Unavailable("Нет данных трека".into()))?;
    Ok(json!({"success":true,"playing":true,"title":item.title,"artist":item.subtitle,"track_id":item.item_ref,"service":item.service_id}).to_string())
}
