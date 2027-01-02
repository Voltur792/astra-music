mod commands;
mod connections;
mod credentials;
pub mod desktop;
mod discord;
mod voice_audio;
pub mod engine;
mod integration;
mod keys;
mod local;
mod radio;
mod remote;
pub mod screen_color;
mod session;
mod settings;
mod spectrum;
pub mod spotify;
mod spotify_edge;
mod spotify_player;
mod support;
mod track;
mod vk;
pub mod vk_login;
mod yandex;

#[cfg(unix)]
pub use keys::run as run_hotkeys;
pub use session::{Command, Playback, Player, State};
pub use track::{Service, Track};

#[cfg(windows)]
fn music_window() -> tao::window::WindowBuilder {
    use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows};
    use tao::window::{Icon, WindowBuilder};

    let icon = std::env::current_exe().ok().and_then(|exe| {
        let root = exe.parent()?.parent()?;
        Icon::from_path(root.join("ui/desktop-widget.ico"), None).ok()
    });
    WindowBuilder::new()
        .with_window_icon(icon.clone())
        .with_taskbar_icon(icon)
}

#[cfg(unix)]
fn music_window() -> tao::window::WindowBuilder {
    tao::window::WindowBuilder::new()
}

#[cfg(target_os = "linux")]
fn wake_gtk(interval: std::time::Duration) {
    // Tao's Gtk backend waits for a native event before checking WaitUntil.
    // Wake idle windows to receive commands and EOF even without input.
    gtk::glib::timeout_add_local(interval, || gtk::glib::ControlFlow::Continue);
}

fn build_webview<'a>(
    builder: wry::WebViewBuilder<'a>,
    window: &'a tao::window::Window,
) -> wry::Result<wry::WebView> {
    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        // The GTK container works with both X11 and Wayland.
        builder.build_gtk(window.default_vbox().expect("Tao default GTK container"))
    }
    #[cfg(not(target_os = "linux"))]
    builder.build(window)
}
