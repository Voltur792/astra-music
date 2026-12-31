use astra_music::Player;
use astra_plugin_sdk::{prelude::*, testing::Harness};
use std::process::Command;

#[test]
fn settings_and_disconnects_are_isolated_and_persistent() {
    // The plugin reads its data directory from the environment. Keep the real
    // profile and concurrent tests outside the child process.
    let root = std::env::temp_dir().join(format!("astra-music-settings-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "isolated_profile"])
        .env("ASTRA_MUSIC_DATA_DIR", &root)
        .env("ASTRA_MUSIC_TEST_PROFILE", &root)
        .status()
        .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(result.success());
}

#[tokio::test]
async fn isolated_profile() {
    let Some(root) = std::env::var_os("ASTRA_MUSIC_TEST_PROFILE") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    assert_eq!(
        std::env::var_os("ASTRA_MUSIC_DATA_DIR").as_deref(),
        Some(root.as_os_str())
    );
    std::fs::write(
        root.join("settings.json"),
        json!({
            "desktop_widget":{"enabled":true,"x":-5000,"y":50,"on_top":true,"transparency":25},
            "yandex":{"token":"test-only"}, "vk":{"token":"test-only"}
        })
        .to_string(),
    )
    .unwrap();
    for dir in ["vk-browser-profile", "spotify-browser-profile"] {
        std::fs::create_dir(root.join(dir)).unwrap();
    }
    std::fs::write(root.join("vk-session-v3.json"), "{}").unwrap();
    let (player, _) = Player::new();
    let host = Harness::new(player).start().await.unwrap();
    let response = host
        .ui_call("music_desktop_set", json!({"reset_position":true}))
        .await
        .unwrap();
    let settings: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert_eq!(
        settings["settings"],
        json!({"enabled":true,"on_top":true,"transparency":25})
    );
    assert!(
        host.call_tool("save_token", json!({"service":"yandex","token":""}))
            .await
            .is_err()
    );
    assert!(
        host.call_tool("open_spotify", json!({"url":"https://example.org/track/1"}))
            .await
            .is_err()
    );
    assert!(
        host.call_tool("remove_token", json!({"service":"../other"}))
            .await
            .is_err()
    );
    assert!(root.join("vk-session-v3.json").exists());
    let station = json!({"url":"https://example.org/radio","name":"Test","station_id":"test"});
    host.ui_call("music_stations_saved", json!({"station":station}))
        .await
        .unwrap();
    host.ui_call("music_stations_saved", json!({"station":station}))
        .await
        .unwrap();
    assert!(
        host.ui_call(
            "music_stations_saved",
            json!({"station":{"url":"http://127.0.0.1/"}})
        )
        .await
        .is_err()
    );
    host.ui_call(
        "music_hotkeys",
        json!({"bindings":{"seek_step":15,"forward":{"vk":39,"modifiers":1}}}),
    )
    .await
    .unwrap();
    assert!(
        host.ui_call(
            "music_hotkeys",
            json!({"bindings":{"forward":{"vk":39,"modifiers":0}}})
        )
        .await
        .is_err()
    );
    host.call_tool("remove_token", json!({"service":"vk"}))
        .await
        .unwrap();
    assert!(!root.join("vk-session-v3.json").exists());
    assert!(!root.join("vk-browser-profile").exists());
    assert!(root.join("spotify-browser-profile").exists());
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("settings.json")).unwrap()).unwrap();
    assert!(saved.get("vk").is_none());
    assert_eq!(saved["yandex"]["token"], "test-only");
    host.ui_call("music_yandex_disconnect", json!({}))
        .await
        .unwrap();
    host.ui_call("music_spotify_forget", json!({}))
        .await
        .unwrap();
    assert!(!root.join("spotify-browser-profile").exists());
    host.shutdown().await;
    let (player, _) = Player::new();
    let host = Harness::new(player).start().await.unwrap();
    let keys: serde_json::Value =
        serde_json::from_str(&host.ui_call("music_hotkeys", json!({})).await.unwrap()).unwrap();
    assert_eq!(keys["bindings"]["seek_step"], 15);
    assert_eq!(keys["bindings"]["forward"]["modifiers"], 1);
    let stations: serde_json::Value = serde_json::from_str(
        &host
            .ui_call("music_stations_saved", json!({}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(stations["stations"].as_array().unwrap().len(), 1);
    assert_eq!(stations["stations"][0]["station_id"], "test");
    assert_eq!(
        host.ui_call("music_desktop_get", json!({})).await.unwrap(),
        response
    );
    host.shutdown().await;
}
