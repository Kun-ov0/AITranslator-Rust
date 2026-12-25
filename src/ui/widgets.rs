use super::*;

use std::sync::atomic::{AtomicU64, Ordering};

use ai_translator::model::TemplateType;
use gpui_kit::InteractiveElement as _;

pub fn now_str() -> String {
    chrono::Local::now().format("%Y/%m/%d %H:%M:%S").to_string()
}

pub fn icon(name: LucideIcon, size_units: f32, color: Rgba, theme: &UiTheme) -> impl IntoElement {
    lucide(name).size(theme.space(size_units)).text_color(color)
}

/// 桌面约定：按钮使用箭头光标（库默认给按钮设置了手形光标，这里统一覆盖）。
pub fn btn(id: impl Into<ElementId>) -> Button {
    Button::new(id).cursor_default()
}

/// 为任意元素附加一个主题化 Tooltip（悬停或键盘聚焦时显示）。
pub fn with_tooltip<E: IntoElement>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    element: E,
) -> impl IntoElement {
    let label: SharedString = label.into();
    div()
        .id(id)
        .child(element)
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(window, cx)
        })
}

pub fn make_select(
    items: &[String],
    current: Option<&str>,
    window: &mut Window,
    cx: &mut Context<AppRoot>,
) -> Entity<SelectState> {
    let select_items: Vec<SelectItem> = items
        .iter()
        .map(|name| SelectItem::new(name.clone(), name.clone()))
        .collect();
    let value = current
        .filter(|v| items.iter().any(|i| i == v))
        .map(|v| SharedString::from(v.to_string()));
    cx.new(|cx| {
        let mut state = SelectState::new(select_items, window, cx);
        state.set_value(value, window, cx);
        state
    })
}

pub fn update_select(
    select: &Entity<SelectState>,
    items: Vec<String>,
    value: Option<&str>,
    window: &mut Window,
    cx: &mut Context<AppRoot>,
) {
    let select_items: Vec<SelectItem> = items
        .iter()
        .map(|name| SelectItem::new(name.clone(), name.clone()))
        .collect();
    let value = value
        .filter(|v| items.iter().any(|i| i == v))
        .map(|v| SharedString::from(v.to_string()));
    select.update(cx, |state, cx| {
        state.set_items(select_items, cx);
        state.set_value(value, window, cx);
    });
}

pub fn set_input(
    input: &Entity<InputState>,
    value: &str,
    window: &mut Window,
    cx: &mut Context<AppRoot>,
) {
    if input.read(cx).value().to_string() != value {
        let value = value.to_string();
        input.update(cx, |state, cx| state.set_value(value, window, cx));
    }
}

pub fn scan_template_configs(paths: &AppPaths) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = fs::read_dir(paths.templates_dir()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    names.push(stem.to_string());
                }
            }
        }
    }
    names.sort();
    names
}

pub fn scan_communicators(paths: &AppPaths) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = fs::read_dir(paths.communicator_dir()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    names.push(stem.to_string());
                }
            }
        }
    }
    names.sort();
    names
}

fn scan_files(dir: &Path, ext: &str, kind: TemplateType) -> Vec<TemplateItem> {
    let mut items = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    items.push(TemplateItem::new(stem, kind));
                }
            }
        }
    }
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items
}

pub fn scan_template_dics(paths: &AppPaths) -> Vec<TemplateDic> {
    let mut dics = Vec::new();
    if let Ok(entries) = fs::read_dir(paths.templates_dir()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            dics.push(TemplateDic {
                name: name.to_string(),
                clean: scan_files(&path.join("清理规则"), "csx", TemplateType::Clean),
                prompt: scan_files(&path.join("提示词"), "json", TemplateType::Prompt),
                replace: scan_files(&path.join("名词替换"), "json", TemplateType::Replace),
                verification: scan_files(&path.join("校验规则"), "csx", TemplateType::Verification),
            });
        }
    }
    dics.sort_by(|a, b| a.name.cmp(&b.name));
    dics
}

pub fn template_file_names(
    dics: &[TemplateDic],
    dic: Option<&str>,
) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let Some(dic) = dic.and_then(|name| dics.iter().find(|d| d.name == name)) else {
        return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    };
    (
        dic.prompt.iter().map(|t| t.name.clone()).collect(),
        dic.replace.iter().map(|t| t.name.clone()).collect(),
        dic.clean.iter().map(|t| t.name.clone()).collect(),
        dic.verification.iter().map(|t| t.name.clone()).collect(),
    )
}

pub fn task_menu_items(entity: &Entity<AppRoot>, task: &TaskView, paths: &AppPaths) -> Vec<MenuItem> {
    let dic = task.dic_name.clone();
    let state = task.config.state;
    let can_set = matches!(state, TaskState::Initialized | TaskState::Pause);
    let can_merge = state == TaskState::WaitMerge;
    let has_failed = has_failed_data(paths, &dic, task.config.translate_type);
    let can_retry = has_failed && matches!(state, TaskState::WaitMerge | TaskState::Pause);

    let make_item = |id: &'static str,
                     label: &'static str,
                     icon: LucideIcon,
                     disabled: bool,
                     action: fn(&mut AppRoot, &str, &mut Window, &mut Context<AppRoot>)| {
        let app = entity.clone();
        let dic = dic.clone();
        MenuItem::new(id, label)
            .icon(icon)
            .disabled(disabled)
            .on_click(move |_, window, cx| {
                let app = app.clone();
                let dic = dic.clone();
                let _ = app.update(cx, |this, cx| action(this, &dic, window, cx));
            })
    };

    vec![
        make_item(
            "task.set",
            "设置翻译参数",
            LucideIcon::SlidersHorizontal,
            !can_set,
            |this, dic, window, cx| this.open_task_config(dic, window, cx),
        ),
        make_item(
            "task.retry",
            "重翻错误部分",
            LucideIcon::RotateCcw,
            !can_retry,
            |this, dic, _, cx| this.retranslate_failed(dic, cx),
        ),
        make_item(
            "task.merge",
            "合并",
            LucideIcon::GitMerge,
            !can_merge,
            |this, dic, _, cx| this.merge_task_action(dic, cx),
        ),
        MenuItem::separator(),
        make_item(
            "task.open",
            "打开文件夹",
            LucideIcon::FolderOpen,
            false,
            |this, dic, _, cx| this.open_task_folder(dic, cx),
        ),
        {
            let app = entity.clone();
            let dic = dic.clone();
            MenuItem::new("task.delete", "删除任务")
                .icon(LucideIcon::Trash)
                .destructive()
                .on_click(move |_, _, cx| {
                    let app = app.clone();
                    let dic = dic.clone();
                    let _ = app.update(cx, |this, cx| this.request_remove_task(&dic, cx));
                })
        },
    ]
}

pub fn build_task_menu(
    entity: &Entity<AppRoot>,
    task: &TaskView,
    paths: &AppPaths,
    cx: &mut Context<AppRoot>,
) -> Entity<MenuState> {
    let items = task_menu_items(entity, task, paths);
    cx.new(|cx| MenuState::new(items, cx))
}

pub fn open_path_with_system(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe").arg(path).spawn()?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn()?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
    }
    Ok(())
}

static DIC_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn generate_dic_name() -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = DIC_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("t{nanos:x}{counter:x}")
}

/// 将终结符列表转成界面可读的转义文本（每个一行）。
pub fn escape_stops(stops: &[String]) -> String {
    stops
        .iter()
        .map(|stop| escape_stop(stop))
        .collect::<Vec<_>>()
        .join("\n")
}

fn escape_stop(stop: &str) -> String {
    let mut out = String::with_capacity(stop.len());
    for c in stop.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '\0' => out.push_str("\\0"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0B' => out.push_str("\\v"),
            other => out.push(other),
        }
    }
    out
}

/// 将界面转义文本还原为终结符列表。
pub fn unescape_stops(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .filter(|line| !line.is_empty())
        .map(unescape_stop)
        .collect()
}

fn unescape_stop(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('\'') => out.push('\''),
            Some('"') => out.push('"'),
            Some('0') => out.push('\0'),
            Some('a') => out.push('\x07'),
            Some('b') => out.push('\x08'),
            Some('f') => out.push('\x0C'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('v') => out.push('\x0B'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}
