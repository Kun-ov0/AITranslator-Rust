#![cfg_attr(windows, windows_subsystem = "windows")]

mod ui;

use ai_translator::engine::Engine;
use ai_translator::model::AppConfig;
use ai_translator::paths::AppPaths;
use ai_translator::persist::load_json;
use gpuicn::app::AppConfig as UiAppConfig;
use gpuicn::theme::{Appearance, UiTheme, follow_system};
use gpui_icons::LucideAssetSource;
use gpui_kit::{App, AppContext as _, Bounds, WindowBounds, size};

use crate::ui::AppRoot;

fn main() {
    let paths = AppPaths::from_env();
    if let Err(err) = paths.ensure_layout() {
        eprintln!("初始化数据目录失败: {err}");
    }

    // 提前读取基础配置，用于决定启动时的外观。
    let saved: AppConfig = if paths.config_path().exists() {
        load_json(&paths.config_path()).unwrap_or_default()
    } else {
        AppConfig::default()
    };
    let appearance = match saved.appearance.as_deref() {
        Some("dark") => Appearance::Dark,
        Some("light") => Appearance::Light,
        _ => Appearance::System,
    };

    let (tx, rx) = async_channel::unbounded();
    let engine = Engine::new(paths.clone(), tx);

    let base_theme = UiTheme::neutral_light();
    let config = UiAppConfig::new("AI Translator")
        .appearance(appearance)
        .window_options(gpuicn::title_bar::title_bar_window_options());
    let paths_for_root = paths.clone();
    let engine_for_root = engine.clone();
    let engine_for_close = engine.clone();

    let application = gpui_kit::platform::application().with_assets(LucideAssetSource);
    application.run(move |cx: &mut App| {
        let mut options = config.install(cx);
        options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(base_theme.space(250.), base_theme.space(168.)),
            cx,
        )));
        options.window_min_size = Some(size(base_theme.space(200.), base_theme.space(120.)));
        if let Some(titlebar) = options.titlebar.as_mut() {
            if titlebar.title.is_none() {
                titlebar.title = Some("AI Translator".into());
            }
        }

        let paths = paths_for_root.clone();
        let engine = engine_for_root.clone();
        let rx = rx.clone();
        cx.open_window(options, move |window, cx| {
            follow_system(window, cx).detach();
            let engine_for_close = engine_for_close.clone();
            window.on_window_should_close(cx, move |_window, _cx| {
                engine_for_close.shutdown();
                true
            });
            cx.new(|cx| AppRoot::new(window, cx, paths.clone(), engine.clone(), rx.clone()))
        })
        .expect("打开应用窗口失败");
        cx.activate(true);
    });

    engine.shutdown();
}
