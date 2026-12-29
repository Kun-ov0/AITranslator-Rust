#![cfg_attr(windows, windows_subsystem = "windows")]

mod ui;

use std::borrow::Cow;

use ai_translator::engine::Engine;
use ai_translator::model::AppConfig;
use ai_translator::paths::AppPaths;
use ai_translator::persist::load_json;
use gpuicn::app::AppConfig as UiAppConfig;
use gpuicn::theme::{Appearance, UiFonts, UiTheme, follow_system};
use gpui_icons::LucideAssetSource;
use gpui_kit::{App, AppContext as _, Bounds, WindowBounds, size};

use crate::ui::AppRoot;

/// 界面字体族：MiSans（Regular / Semibold / Bold），日志等宽区域保留 Geist Mono。
const UI_FONT_FAMILY: &str = "MiSans";

fn app_fonts() -> Vec<Cow<'static, [u8]>> {
    let mut fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../MiSans/MiSans/ttf/MiSans-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../MiSans/MiSans/ttf/MiSans-Semibold.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../MiSans/MiSans/ttf/MiSans-Bold.ttf").as_slice()),
    ];
    // 保留 gpuicn 自带的 Geist Mono 作为等宽字体
    if let Some(mono) = gpuicn::app::bundled_fonts().into_iter().last() {
        fonts.push(mono);
    }
    fonts
}

fn apply_misans_fonts(theme: &mut UiTheme) {
    theme.fonts = UiFonts {
        body: UI_FONT_FAMILY.into(),
        heading: UI_FONT_FAMILY.into(),
        mono: "Geist Mono".into(),
    };
}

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

    let mut light_theme = UiTheme::neutral_light();
    let mut dark_theme = UiTheme::neutral_dark();
    apply_misans_fonts(&mut light_theme);
    apply_misans_fonts(&mut dark_theme);
    let base_theme = light_theme.clone();
    let config = UiAppConfig::new("AI Translator")
        .themes(light_theme, dark_theme)
        .appearance(appearance)
        .fonts(app_fonts())
        .window_options(gpuicn::title_bar::title_bar_window_options());
    let paths_for_root = paths.clone();
    let engine_for_root = engine.clone();
    let engine_for_close = engine.clone();

    let application = gpui_kit::platform::application().with_assets(LucideAssetSource);
    application.run(move |cx: &mut App| {
        let mut options = config.install(cx);
        // gpuicn 在配色与模式未变化时会跳过主题安装（不比较字体），这里强制同步一次自定义字体
        let mut theme = UiTheme::read(cx).clone();
        apply_misans_fonts(&mut theme);
        UiTheme::set(cx, theme);
        // 竖版工作台：默认 480×760，最小 420×640
        options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(base_theme.space(120.), base_theme.space(190.)),
            cx,
        )));
        options.window_min_size = Some(size(base_theme.space(105.), base_theme.space(160.)));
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
