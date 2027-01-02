use crate::{Player, spotify_player::Action, vk::Vk, yandex::Yandex};
use serde_json::{Value, json};

#[derive(Default)]
struct Status {
    generation: u64,
    status: &'static str,
    message: String,
}

impl Status {
    fn start(&mut self) -> u64 {
        self.generation += 1;
        self.status = "checking";
        self.message = "Проверяю подключение…".into();
        self.generation
    }

    fn snapshot(&self) -> Value {
        let status = if self.status.is_empty() {
            "disconnected"
        } else {
            self.status
        };
        json!({"status":status,"ready":status=="ready","message":self.message})
    }

    fn finish(&mut self, generation: u64, result: Result<(), String>) {
        if generation != self.generation {
            return;
        }
        match result {
            Ok(()) => {
                self.status = "ready";
                self.message = "Подключено".into();
            }
            Err(error) => {
                self.status = "error";
                self.message = error;
            }
        }
    }

    fn disconnected(&mut self, message: &str) {
        self.generation += 1;
        self.status = "disconnected";
        self.message = message.into();
    }
}

#[derive(Default)]
pub(crate) struct Connections {
    yandex: Status,
    vk: Status,
    spotify: Status,
}

impl Connections {
    pub(crate) fn shutdown(&mut self) {
        self.vk.generation += 1;
        self.spotify.generation += 1;
        self.yandex.generation += 1;
    }

    pub(crate) fn disconnect_yandex(&mut self) {
        self.yandex.disconnected("Укажите токен Яндекс Музыки");
    }
    pub(crate) fn disconnect_spotify(&mut self) {
        self.spotify.disconnected("Войдите в Spotify");
    }
    pub(crate) fn close_spotify(&mut self) {
        self.spotify.disconnected("Spotify закрыт");
    }
    pub(crate) fn disconnect_vk(&mut self) {
        self.vk.disconnected("Войдите через VK");
    }
    pub fn snapshot(&self) -> Value {
        json!({"yandex":self.yandex.snapshot(),"vk":self.vk.snapshot(),"spotify":self.spotify.snapshot()})
    }

    pub(crate) fn spotify_result(&mut self, generation: u64, result: Result<(), String>) {
        self.spotify.finish(generation, result);
    }

    pub(crate) fn spotify_confirmed(&mut self) {
        if self.spotify.status != "ready" {
            self.spotify.generation += 1;
            self.spotify.finish(self.spotify.generation, Ok(()));
        }
    }

    pub(crate) fn spotify_lost(&mut self, error: String) {
        self.spotify.finish(self.spotify.generation, Err(error));
    }

    pub(crate) fn login(&mut self, service: &str) {
        let status = if service == "vk" {
            &mut self.vk
        } else {
            &mut self.spotify
        };
        status.disconnected("Завершите вход в окне сервиса");
    }
}

impl Player {
    pub(crate) fn warm_connections(&self) {
        self.refresh_connection("all");
    }

    pub(crate) fn refresh_connection(&self, service: &str) {
        if self.remote.lock().unwrap().closed {
            return;
        }
        if service == "all" || service == "yandex" {
            let generation = self.remote.lock().unwrap().connections.yandex.start();
            let remote = self.remote.clone();
            std::thread::spawn(move || {
                let result = Yandex::connect().and_then(|client| client.verify());
                let mut state = remote.lock().unwrap();
                let status = &mut state.connections.yandex;
                if generation != status.generation {
                    return;
                }
                if crate::settings::get("yandex")["token"]
                    .as_str()
                    .is_none_or(|v| v.trim().is_empty())
                {
                    status.disconnected("Укажите токен Яндекс Музыки");
                } else {
                    status.finish(generation, result);
                }
            });
        }
        if service == "all" || service == "vk" {
            let generation = {
                let mut state = self.remote.lock().unwrap();
                if state.vk_forgetting {
                    return;
                }
                state.connections.vk.start()
            };
            let player = self.clone();
            std::thread::spawn(move || {
                let result = Vk::connect().and_then(|client| client.mine_preview());
                let mut state = player.remote.lock().unwrap();
                if generation != state.connections.vk.generation || state.vk_login {
                    return;
                }
                if !Vk::has_session() {
                    state.connections.vk.disconnected("Войдите через VK");
                    return;
                }
                let result = result.and_then(|tracks| {
                    state.vk_preview = tracks;
                    player.warm_vk_window(&mut state)
                });
                if !state.vk_active() {
                    state.vk_status = if result.is_ok() {
                        "VK подключён".into()
                    } else {
                        String::new()
                    };
                }
                state.connections.vk.finish(generation, result);
            });
        }
        if service == "all" || service == "spotify" {
            let mut state = self.remote.lock().unwrap();
            if state.spotify_login
                || state.spotify_closing
                || (service == "all" && crate::settings::get("spotify_auto_connect") == false)
            {
                return;
            }
            if state.spotify_playing && state.spotify.is_some() && self.has_spotify_session() {
                state.connections.spotify_confirmed();
                return;
            }
            state.spotify_status.clear();
            let saved = crate::yandex::data_dir()
                .is_ok_and(|dir| dir.join("spotify-browser-profile/Default").is_dir());
            if !saved {
                state.connections.spotify.disconnected("Войдите в Spotify");
                return;
            }
            let generation = state.connections.spotify.start();
            drop(state);
            self.spotify_send(Action::Warm(generation));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmed_playback_supersedes_a_late_connection_check() {
        let mut connections = Connections::default();
        let generation = connections.spotify.start();
        connections.spotify_confirmed();
        connections.spotify_result(generation, Err("Таймаут".into()));
        assert_eq!(connections.snapshot()["spotify"]["ready"], true);
        assert_eq!(connections.snapshot()["spotify"]["message"], "Подключено");
    }

    #[test]
    fn old_checks_do_not_replace_new_session() {
        let mut connections = Connections::default();
        let first = connections.vk.start();
        let second = connections.vk.start();
        connections.vk.finish(second, Ok(()));
        connections.vk.finish(first, Err("Ошибка".into()));
        assert_eq!(connections.snapshot()["vk"]["ready"], true);
        connections.login("vk");
        connections.vk.finish(second, Ok(()));
        assert_eq!(connections.snapshot()["vk"]["ready"], false);
    }
}
