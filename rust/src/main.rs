use astra_music::Player;
use astra_plugin_sdk::prelude::*;

fn player() -> Player {
    #[cfg(unix)]
    match std::env::args().nth(1).as_deref() {
        Some(mode @ ("--choose-files" | "--choose-folder")) => {
            let result = astra_music::engine::pick_music(mode == "--choose-folder")
                .and_then(|files| Ok(serde_json::to_string(&files)?));
            match result {
                Ok(files) => {
                    println!("{files}");
                    std::process::exit(0);
                }
                Err(_) => std::process::exit(1),
            }
        }
        Some("--music-hotkeys") => std::process::exit(astra_music::run_hotkeys()),
        #[cfg(target_os = "macos")]
        Some("--vk-clear-store") => {
            std::process::exit(if astra_music::vk_login::clear_store().is_ok() {
                0
            } else {
                1
            })
        }
        _ => {}
    }
    if std::env::args().nth(1).as_deref() == Some("--screen-color") {
        std::process::exit(astra_music::screen_color::run());
    }
    if std::env::args().nth(1).as_deref() == Some("--desktop") {
        std::process::exit(if astra_music::desktop::run().is_ok() {
            0
        } else {
            1
        });
    }
    if std::env::args().nth(1).as_deref() == Some("--vk-site") {
        std::process::exit(if astra_music::vk_login::site().is_ok() {
            0
        } else {
            1
        });
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--vk-login")
    {
        std::process::exit(if astra_music::vk_login::open().is_ok() {
            0
        } else {
            1
        });
    }
    let mut args = std::env::args_os().skip(1);
    let mut files = Vec::new();
    let mut autoplay = false;
    let mut artwork = String::new();
    while let Some(arg) = args.next() {
        if arg == "--autoplay" {
            autoplay = true;
        } else if arg == "--file"
            && let Some(path) = args.next()
        {
            files.push(path.into());
        } else if arg == "--artwork"
            && let Some(url) = args.next()
        {
            artwork = url.to_string_lossy().into_owned();
        }
    }
    Player::with_files(files, autoplay).with_artwork(artwork)
}

astra::main!(player());
