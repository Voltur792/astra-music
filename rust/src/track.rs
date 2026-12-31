use astra_plugin_sdk::MusicItem;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Service {
    Local,
    Yandex,
    Vk,
    Spotify,
    InternetRadio,
}

impl Service {
    pub fn id(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Yandex => "yandex",
            Self::Vk => "vk",
            Self::Spotify => "spotify",
            Self::InternetRadio => "internet_radio",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Local => "Astra Music",
            Self::Yandex => "Яндекс Музыка",
            Self::Vk => "VK Музыка",
            Self::Spotify => "Spotify",
            Self::InternetRadio => "Интернет-радио",
        }
    }

    fn artwork(self, raw: &str) -> Option<String> {
        let raw = raw.trim();
        let input = match self {
            Self::Yandex if !raw.contains("://") => {
                format!("https://{}", raw.trim_start_matches('/')).replace("%%", "200x200")
            }
            Self::Yandex => raw.replace("%%", "200x200"),
            Self::Vk if raw.starts_with("//") => format!("https:{raw}"),
            _ => raw.to_owned(),
        };
        let url = Url::parse(&input).ok()?;
        if url.scheme() != "https"
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let host = url.host_str()?;
        let domains: &[&str] = match self {
            Self::Yandex => &["yandex.ru", "yandex.net"],
            Self::Vk => &["vk.com", "vkuserphoto.ru", "userapi.com", "vkuseraudio.net"],
            Self::Spotify => {
                let id = url.path().strip_prefix("/image/")?;
                return (host == "i.scdn.co"
                    && !id.is_empty()
                    && id.len() <= 128
                    && id.bytes().all(|b| b.is_ascii_alphanumeric())
                    && url.query().is_none()
                    && url.fragment().is_none())
                .then(|| url.to_string());
            }
            Self::Local => &["raw.githubusercontent.com"],
            Self::InternetRadio => return None,
        };
        domains
            .iter()
            .any(|d| host == *d || host.strip_suffix(d).is_some_and(|s| s.ends_with('.')))
            .then(|| url.to_string())
    }
}

/// Wire format shared with saved queues and 2.5.5 search responses.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Track {
    pub service: Service,
    pub track_id: String,
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub context_id: String,
    #[serde(default)]
    pub extra: serde_json::Value,
    #[serde(default)]
    pub cover_url: String,
    #[serde(default)]
    pub duration_seconds: f64,
}

impl Track {
    pub(crate) fn public_url(&self) -> String {
        let Ok(url) = Url::parse(&self.url) else {
            return String::new();
        };
        let host = match self.service {
            Service::Yandex => "music.yandex.ru",
            Service::Vk => "vk.com",
            Service::Spotify => "open.spotify.com",
            Service::InternetRadio | Service::Local => return String::new(),
        };
        if url.scheme() != "https"
            || url.host_str() != Some(host)
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return String::new();
        }
        let path = url.path();
        if !path.starts_with("/track/")
            && !(self.service == Service::Vk && path.starts_with("/audio"))
        {
            return String::new();
        }
        format!("https://{host}{path}")
    }

    pub fn item(&self) -> MusicItem {
        let id = match self
            .extra
            .get("owner_id")
            .filter(|_| self.service == Service::Vk)
        {
            Some(serde_json::Value::String(owner)) => format!("{owner}_{}", self.track_id),
            Some(serde_json::Value::Number(owner)) => format!("{owner}_{}", self.track_id),
            _ => self.track_id.clone(),
        };
        MusicItem {
            item_ref: id,
            kind: "track".into(),
            title: self.title.clone(),
            subtitle: self.artist.clone(),
            album: self.album.clone(),
            artwork_url: self.service.artwork(&self.cover_url).unwrap_or_default(),
            duration_seconds: self.duration_seconds.max(0.0),
            service_id: self.service.id().into(),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_templates_and_rejects_untrusted_covers() {
        assert_eq!(
            Service::Yandex.artwork("avatars.yandex.net/a/%%").unwrap(),
            "https://avatars.yandex.net/a/200x200"
        );
        assert!(Service::Vk.artwork("//img.userapi.com/a").is_some());
        assert!(
            Service::Spotify
                .artwork("https://i.scdn.co/image/abc123")
                .is_some()
        );
        for value in [
            "https://evil-yandex.net/a",
            "https://yandex.net@evil.org/a",
            "http://yandex.net/a",
            "https://user@yandex.net/a",
        ] {
            assert!(Service::Yandex.artwork(value).is_none());
        }
        assert!(
            Service::Spotify
                .artwork("https://i.scdn.co/image/a?token=1")
                .is_none()
        );
    }
}
