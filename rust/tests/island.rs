use astra_music::{Playback, Player, State};
use astra_plugin_sdk::prelude::*;
use astra_plugin_sdk::testing::Harness;

fn playback(service: &str, title: &str) -> Playback {
    let track = serde_json::from_value(json!({
        "service": service, "track_id": "42", "title": title, "artist": "Исполнитель",
        "extra": {"owner_id": "-27"}, "duration_seconds": 180.5,
        "cover_url": "avatars.yandex.net/cover/%%",
        "url": "https://music.yandex.ru/track/42?private=1"
    }))
    .unwrap();
    Playback {
        track,
        controls: vec!["pause".into(), "play".into()],
        volume_percent: 70,
        liked: false,
        shuffle: false,
        repeat: "off".into(),
    }
}

#[tokio::test]
async fn speech_keeps_the_selected_volume_visible_and_restores_the_latest_choice() {
    let (player, mut commands) = Player::new();
    let host = Harness::new(player.clone()).start().await.unwrap();
    let mut song = playback("yandex", "Тест");
    song.controls.push("volume".into());
    let revision = player.start(song, None);
    player.report(revision, State::Playing, 19.0);
    for (previous, current) in [("ready", "listening"), ("listening", "processing")] {
        let event = json!({"previous":previous,"current":current}).to_string();
        host.event("state_changed", &event).await;
        assert!(commands.try_recv().is_err());
    }
    let worker = tokio::spawn(async move {
        for expected in ["10", "10", "18", "26", "34", "42", "50"] {
            let command = commands.recv().await.unwrap();
            assert_eq!(command.request.value, expected);
            command.reply.send(Ok(())).unwrap();
        }
    });
    host.event("tts_started", "{}").await;
    assert_eq!(host.music_snapshot().unwrap().sessions[0].volume_percent, 70);
    host.execute_action("music_volume_5", json!({})).await.unwrap();
    let state = host.ui_call("music_playback_state", json!({})).await.unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&state).unwrap()["volume"], 50);
    host.event("state_changed", r#"{"previous":"ready","current":"speaking"}"#).await;
    host.event("tts_completed", "{}").await;
    host.event("state_changed", r#"{"previous":"speaking","current":"ready"}"#).await;
    host.event("tts_started", "{}").await;
    host.event("tts_completed", "{}").await;
    worker.await.unwrap();
    host.shutdown().await;
}

#[tokio::test]
async fn voice_controls_and_actions_use_the_active_session() {
    let (player, mut commands) = Player::new();
    let host = Harness::new(player.clone()).start().await.unwrap();
    let mut song = playback("yandex", "Тест");
    song.controls.extend(["seek".into(), "volume".into()]);
    let revision = player.start(song, None);
    player.report(revision, State::Playing, 19.0);
    let worker = tokio::spawn(async move {
        for (action, value) in [
            ("volume", "50"),
            ("seek", "29"),
            ("pause", ""),
            ("stop", ""),
        ] {
            let command = commands.recv().await.unwrap();
            assert_eq!(command.revision, revision);
            assert_eq!(command.request.action, action);
            assert_eq!(command.request.value, value);
            command.reply.send(Ok(())).unwrap();
        }
    });
    host.execute_action("music_volume_5", json!({}))
        .await
        .unwrap();
    host.call_tool(
        "control_music_playback",
        json!({"action":"forward","value":10}),
    )
    .await
    .unwrap();
    host.execute_action("music_pause", json!({})).await.unwrap();
    host.execute_action("music_stop", json!({})).await.unwrap();
    worker.await.unwrap();
    host.shutdown().await;
}

#[tokio::test]
async fn text_trigger_controls_the_active_player_and_validates_levels() {
    let (player, mut commands) = Player::new();
    let host = Harness::new(player.clone()).start().await.unwrap();
    let mut track = playback("yandex", "Тест");
    track.controls.push("volume".into());
    let revision = player.start(track, None);
    for args in [
        json!({"action":"set_level"}),
        json!({"action":"set_level","level":11}),
        json!({"action":"invalid"}),
    ] {
        assert!(host.execute_action("music_shortcut", args).await.is_err());
    }
    assert!(commands.try_recv().is_err());
    for (args, name, value) in [
        (json!({"action":"set_level","level":4}), "volume", "40"),
        (json!({"action":"pause"}), "pause", ""),
    ] {
        let (result, ()) = tokio::join!(host.execute_action("music_shortcut", args), async {
            let cmd = commands.recv().await.unwrap();
            assert_eq!(cmd.revision, revision);
            assert_eq!(cmd.request.action, name);
            assert_eq!(cmd.request.value, value);
            cmd.reply.send(Ok(())).unwrap();
        });
        result.unwrap();
    }
    host.shutdown().await;
}

#[tokio::test]
async fn island_tracks_only_the_current_playback() {
    let (player, _) = Player::new();
    let host = Harness::new(player.clone()).start().await.unwrap();
    let first = player.start(playback("yandex", "Первая"), None);
    let session = host.music_snapshot().unwrap().sessions.remove(0);
    assert_eq!(session.status, "buffering");
    assert_eq!(
        session.artwork_url,
        "https://avatars.yandex.net/cover/200x200"
    );
    assert!(session.this_device);
    assert_eq!(session.track_url, "https://music.yandex.ru/track/42");
    assert!(player.report(first, State::Playing, 15.0));
    let second = player.start(playback("vk", "Вторая"), None);
    assert!(!player.report(first, State::Playing, 50.0));
    player.stop(first);
    assert!(!player.report(second, State::Playing, f64::NAN));
    assert!(player.report(second, State::Paused, 10.0));
    let snapshot = host.music_snapshot().unwrap();
    assert_eq!(snapshot.sessions.len(), 1);
    let active = &snapshot.sessions[0];
    assert_eq!(active.title, "Вторая");
    assert_eq!(active.track_ref, "-27_42");
    assert_eq!(active.status, "paused");
    assert_eq!(active.position_seconds, 10.0);
    assert!(active.artwork_url.is_empty());
    assert!(active.track_url.is_empty());
    assert!(
        host.music_control(MusicControlRequest {
            session_key: session.session_key,
            action: "pause".into(),
            ..Default::default()
        })
        .await
        .is_err()
    );
    player.stop(second);
    assert!(host.music_snapshot().unwrap().sessions.is_empty());
    assert!(!player.report(second, State::Playing, 30.0));
    host.shutdown().await;
}

#[tokio::test]
async fn stalled_backend_cannot_hold_an_island_call_forever() {
    let (player, mut commands) = Player::new();
    let host = Harness::new(player.clone()).start().await.unwrap();
    player.start(playback("spotify", "Песня"), None);
    let request = MusicControlRequest {
        session_key: host
            .music_snapshot()
            .unwrap()
            .sessions
            .remove(0)
            .session_key,
        action: "pause".into(),
        ..Default::default()
    };
    let error = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        host.music_control(request),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(
        error.downcast_ref::<MusicRefusal>().unwrap().code,
        MusicErrorCode::Unavailable
    );
    assert!(commands.try_recv().unwrap().reply.is_closed());
    host.shutdown().await;
}

#[tokio::test]
async fn controls_wait_for_the_player_and_queue_keeps_the_current_item() {
    let (player, mut commands) = Player::new();
    let host = Harness::new(player.clone()).start().await.unwrap();
    let items = (0..60)
        .map(|i| playback("vk", &i.to_string()).track.item())
        .collect();
    let revision = player.start(
        playback("vk", "55"),
        Some(MusicQueue {
            items,
            current_index: 55,
        }),
    );
    let session_key = host
        .music_snapshot()
        .unwrap()
        .sessions
        .remove(0)
        .session_key;
    let queue = host
        .music_get_queue(MusicQueueRequest {
            session_key: session_key.clone(),
            limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(queue.items.len(), 10);
    assert_eq!(queue.items[queue.current_index as usize].title, "55");
    let request = MusicControlRequest {
        session_key,
        action: "pause".into(),
        ..Default::default()
    };
    let (result, ()) = tokio::join!(host.music_control(request.clone()), async {
        let command = commands.recv().await.unwrap();
        assert_eq!(command.revision, revision);
        assert_eq!(command.request.action, "pause");
        player.report(revision, State::Paused, 12.0);
        command.reply.send(Ok(())).unwrap();
    });
    result.unwrap();
    assert_eq!(host.music_snapshot().unwrap().sessions[0].status, "paused");
    drop(commands);
    assert!(host.music_control(request).await.is_err());
    host.shutdown().await;
}
