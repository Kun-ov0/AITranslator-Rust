mod completed;
mod dialogs;
mod logs;
mod manual;
mod model;
mod settings;
mod templates;
mod translate;
mod widgets;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime};

use ai_translator::data::{has_failed_data, load_input, merge_task, save_source_from_input};
use ai_translator::engine::{
    Engine, EngineEvent, ManualRequest, ModelStatus, TaskJob, TaskOutcome, load_template_bundle,
};
use ai_translator::error::AppError;
use ai_translator::model::{
    AppConfig, CommunicatorConfig, CommunicatorType, DefaultTemplateConfig, GenerateFileType,
    SettingsConfig, TaskConfig, TaskState, TaskView, TemplateDic, TemplateItem, TranslateParams,
    TranslateType,
};
use ai_translator::paths::AppPaths;
use ai_translator::persist::{load_json, save_json};
use gpuicn::button::{Button, ButtonSize, ButtonVariant};
use gpuicn::input::{Input, InputState, Textarea, TextareaState};
use gpuicn::menu::{Menu, MenuItem, MenuState};
use gpuicn::select::{Select, SelectEvent, SelectItem, SelectState};
use gpuicn::switch::Switch;
use gpuicn::theme::{Appearance, ThemeMode, UiTheme};
use gpuicn::toast::{Notice, ToastPlacement, ToastState};
use gpui_icons::{LucideIcon, lucide};
#[cfg(not(target_os = "windows"))]
use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Div, ElementId, Entity, FontWeight,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, Rgba, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window, div,
};

use widgets::*;

pub use dialogs::{CommNameMode, DialogState, ParamTarget};
pub use model::CommInputs;

gpui_kit::actions!(translator, [ManualTranslate]);

/// 应用图标（与 exe 图标资源同源），用于窗口内标题栏左侧展示。
static APP_ICON: LazyLock<Arc<gpui_kit::Image>> = LazyLock::new(|| {
    Arc::new(gpui_kit::Image::from_bytes(
        gpui_kit::ImageFormat::Ico,
        include_bytes!("../../assets/Icon.ico").to_vec(),
    ))
});

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Translate,
    Completed,
    Manual,
    Templates,
    Logs,
    Model,
    Settings,
}

impl Pane {
    pub fn title(self) -> &'static str {
        match self {
            Self::Translate => "翻译任务",
            Self::Completed => "已完成",
            Self::Manual => "手动翻译",
            Self::Templates => "翻译模板",
            Self::Logs => "运行日志",
            Self::Model => "模型与接口",
            Self::Settings => "设置",
        }
    }

    /// 窄导航栏使用的两字短标签。
    pub fn short_title(self) -> &'static str {
        match self {
            Self::Translate => "翻译",
            Self::Completed => "完成",
            Self::Manual => "手动",
            Self::Templates => "模板",
            Self::Logs => "日志",
            Self::Model => "模型",
            Self::Settings => "设置",
        }
    }

    pub fn icon(self) -> LucideIcon {
        match self {
            Self::Translate => LucideIcon::Languages,
            Self::Completed => LucideIcon::CircleCheck,
            Self::Manual => LucideIcon::SquarePen,
            Self::Templates => LucideIcon::Layers,
            Self::Logs => LucideIcon::ScrollText,
            Self::Model => LucideIcon::Cpu,
            Self::Settings => LucideIcon::Settings,
        }
    }

    pub const ALL: [Pane; 7] = [
        Pane::Translate,
        Pane::Completed,
        Pane::Manual,
        Pane::Templates,
        Pane::Logs,
        Pane::Model,
        Pane::Settings,
    ];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TargetLanguage {
    Chinese,
    English,
    Japanese,
}

impl TargetLanguage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Chinese => "简体中文",
            Self::English => "English",
            Self::Japanese => "日本語",
        }
    }

    pub fn defaults(self) -> (String, String) {
        match self {
            Self::Chinese => (
                "你是一个翻译模型，可以流畅通顺地将任何语言翻译成简体中文，并联系上下文正确使用人称代词，不擅自添加原文中没有的代词。".to_string(),
                "将下面的文本翻译成中文：".to_string(),
            ),
            Self::English => (
                "You are a translation model. Translate any language fluently and naturally into English. Use pronouns accurately according to context and do not add pronouns that are not in the source.".to_string(),
                "Translate the following text into English:".to_string(),
            ),
            Self::Japanese => (
                "あなたは翻訳モデルです。あらゆる言語のテキストを流暢で自然な日本語に翻訳し、文脈に応じて人称代名詞を正しく使ってください。原文にない代名詞を勝手に追加しないでください。".to_string(),
                "次のテキストを日本語に翻訳してください：".to_string(),
            ),
        }
    }
}

pub struct AppRoot {
    pub paths: AppPaths,
    pub engine: Arc<Engine>,
    pub config: AppConfig,
    pub pane: Pane,

    pub tasks: Vec<TaskView>,
    pub completed: Vec<TaskView>,
    pub active_task: Option<String>,
    pub pending_remove: Option<String>,

    pub logs: VecDeque<String>,
    pub log_scroll: ScrollHandle,

    pub model_status: ModelStatus,
    pub comm_templates: Vec<String>,
    pub comm_current: Option<String>,
    pub comm_form: CommunicatorConfig,
    pub comm_saved: CommunicatorConfig,
    pub comm_inputs: CommInputs,
    pub comm_select: Entity<SelectState>,
    pub model_more_menu: Entity<MenuState>,

    pub manual_input: Entity<TextareaState>,
    pub manual_language: TargetLanguage,
    pub manual_translating: bool,
    pub manual_request_id: u64,
    pub manual_result: String,
    pub manual_error: Option<String>,
    pub manual_system_prompt: String,
    pub manual_user_prompt: String,
    pub manual_params: TranslateParams,
    pub manual_copied: Option<Instant>,

    pub template_configs: Vec<String>,
    pub template_dics: Vec<TemplateDic>,
    pub template_form: DefaultTemplateConfig,
    pub template_history_input: Entity<InputState>,
    pub template_select: Entity<SelectState>,
    pub template_dic_select: Entity<SelectState>,
    pub template_prompt_select: Entity<SelectState>,
    pub template_replace_select: Entity<SelectState>,
    pub template_clean_select: Entity<SelectState>,
    pub template_verify_select: Entity<SelectState>,
    pub template_more_menu: Entity<MenuState>,

    pub settings_form: SettingsConfig,
    pub settings_failed_times: Entity<InputState>,
    pub settings_workers: Entity<InputState>,
    pub settings_select_mtool: Entity<SelectState>,
    pub settings_select_tpp: Entity<SelectState>,
    pub settings_select_srt: Entity<SelectState>,
    pub settings_select_txt: Entity<SelectState>,

    pub dialog: Option<DialogState>,
    pub toasts: Entity<ToastState>,
    pub toast_seq: u64,

    pub task_menus: HashMap<String, Entity<MenuState>>,
    pub new_task_menu: Entity<MenuState>,
    pub _subscriptions: Vec<Subscription>,
}

impl AppRoot {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        paths: AppPaths,
        engine: Arc<Engine>,
        rx: async_channel::Receiver<EngineEvent>,
    ) -> Self {
        let mut startup_logs: VecDeque<String> = VecDeque::new();
        let config: AppConfig = if paths.config_path().exists() {
            match load_json::<AppConfig>(&paths.config_path()) {
                Ok(cfg) => cfg,
                Err(err) => {
                    startup_logs.push_back(format!("[{}]加载基础配置失败: {}", now_str(), err.message()));
                    AppConfig::default()
                }
            }
        } else {
            AppConfig::default()
        };

        // 加载已有任务
        let mut tasks: Vec<TaskView> = Vec::new();
        let mut completed: Vec<TaskView> = Vec::new();
        let mut dirs: Vec<(SystemTime, String)> = Vec::new();
        if let Ok(entries) = fs::read_dir(paths.translated_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                        let created = entry
                            .metadata()
                            .ok()
                            .and_then(|m| m.created().ok())
                            .unwrap_or(SystemTime::UNIX_EPOCH);
                        dirs.push((created, name.to_string()));
                    }
                }
            }
        }
        dirs.sort();
        for (_, dic) in dirs {
            match ai_translator::data::load_task_config(&paths, &dic) {
                Ok(mut cfg) => {
                    cfg.state = cfg.state.normalize_after_restart();
                    let task = TaskView::new(dic, cfg);
                    if task.config.state == TaskState::Completed {
                        completed.push(task);
                    } else {
                        tasks.push(task);
                    }
                }
                Err(err) => {
                    startup_logs.push_back(format!(
                        "[{}]加载任务[{dic}]配置失败: {}",
                        now_str(),
                        err.message()
                    ));
                }
            }
        }

        // 模板与加载器列表
        let template_dics = scan_template_dics(&paths);
        let template_configs = scan_template_configs(&paths);
        let comm_templates = scan_communicators(&paths);

        // 默认加载器
        let mut comm_current = config
            .default_communicator
            .clone()
            .filter(|n| comm_templates.contains(n))
            .or_else(|| comm_templates.first().cloned());
        let comm_form = comm_current
            .as_deref()
            .and_then(|name| load_json::<CommunicatorConfig>(&paths.communicator_file(name)).ok())
            .unwrap_or_default();
        let comm_saved = comm_form.clone();
        if comm_current.is_none() {
            comm_current = None;
        }

        let comm_inputs = CommInputs::new(window, cx, &comm_form);

        // 模板表单初始值：优先第一个模板配置
        let initial_template_name = template_configs.first().cloned();
        let mut template_form = initial_template_name
            .as_deref()
            .and_then(|name| load_json::<DefaultTemplateConfig>(&paths.template_config_file(name)).ok())
            .unwrap_or_else(DefaultTemplateConfig::ui_default);
        template_form.clamp();
        let template_history_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("0 - 50")
                .default_value(template_form.history_count.to_string())
        });

        // 创建下拉选择状态
        let comm_select = make_select(&comm_templates, comm_current.as_deref(), window, cx);
        let template_select = make_select(&template_configs, initial_template_name.as_deref(), window, cx);
        let dic_names: Vec<String> = template_dics.iter().map(|d| d.name.clone()).collect();
        let template_dic_select = make_select(&dic_names, template_form.template_dic.as_deref(), window, cx);
        let (prompt_names, replace_names, clean_names, verify_names) =
            template_file_names(&template_dics, template_form.template_dic.as_deref());
        let template_prompt_select =
            make_select(&prompt_names, template_form.prompt_template.as_deref(), window, cx);
        let template_replace_select =
            make_select(&replace_names, template_form.replace_template.as_deref(), window, cx);
        let template_clean_select =
            make_select(&clean_names, template_form.clean_template.as_deref(), window, cx);
        let template_verify_select =
            make_select(&verify_names, template_form.verification_template.as_deref(), window, cx);

        let settings_form = config.set.clone();
        let settings_failed_times = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("0 - 20")
                .default_value(settings_form.translate_failed_times.max(0).to_string())
        });
        let settings_workers = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("1 - 64")
                .default_value(settings_form.max_workers.clamp(1, 64).to_string())
        });
        let settings_select_mtool = make_select(
            &template_configs,
            settings_form.default_template_mtool.as_deref(),
            window,
            cx,
        );
        let settings_select_tpp = make_select(
            &template_configs,
            settings_form.default_template_tpp.as_deref(),
            window,
            cx,
        );
        let settings_select_srt = make_select(
            &template_configs,
            settings_form.default_template_srt.as_deref(),
            window,
            cx,
        );
        let settings_select_txt = make_select(
            &template_configs,
            settings_form.default_template_txt.as_deref(),
            window,
            cx,
        );

        // 手动翻译输入输出
        let manual_input = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder("在此输入需要翻译的文本，按 Ctrl+Enter 开始翻译")
        });
        let (system_prompt, user_prompt) = TargetLanguage::Chinese.defaults();
        let manual_params = TranslateParams {
            max_tokens: 200,
            temperature: 0.7,
            frequency_penalty: 0.0,
            presence_penalty: 0.0,
            top_p: 0.9,
            stops: vec![
                "\n###".to_string(),
                "\n\n".to_string(),
                "[PAD151645]".to_string(),
                "<|im_end|>".to_string(),
            ],
        };

        let toasts = cx.new(|cx| {
            let mut state = ToastState::new(cx);
            state.set_placement(ToastPlacement::BottomRight, cx);
            state
        });

        let entity = cx.entity();

        // 菜单：新建任务
        let new_task_menu = {
            let app_file = entity.clone();
            let app_folder = entity.clone();
            let items = vec![
                MenuItem::new("new.file", "从文件创建")
                    .icon(LucideIcon::FilePlus)
                    .description("支持 json / srt / txt")
                    .on_click(move |_, window, cx| {
                        let app = app_file.clone();
                        let _ = app.update(cx, |this, cx| this.pick_task_files(window, cx));
                    }),
                MenuItem::new("new.folder", "从文件夹创建")
                    .icon(LucideIcon::FolderPlus)
                    .description("Translator++ 导出的 csv 文件夹")
                    .on_click(move |_, window, cx| {
                        let app = app_folder.clone();
                        let _ = app.update(cx, |this, cx| this.pick_task_folder(window, cx));
                    }),
            ];
            cx.new(|cx| MenuState::new(items, cx))
        };

        // 菜单：加载器更多操作
        let model_more_menu = {
            let app_new = entity.clone();
            let app_rename = entity.clone();
            let app_default = entity.clone();
            let app_delete = entity.clone();
            let items = vec![
                MenuItem::new("comm.new", "新建模板")
                    .icon(LucideIcon::Plus)
                    .on_click(move |_, window, cx| {
                        let app = app_new.clone();
                        let _ = app.update(cx, |this, cx| this.open_comm_name_dialog(CommNameMode::New, window, cx));
                    }),
                MenuItem::new("comm.rename", "重命名当前模板")
                    .icon(LucideIcon::FilePenLine)
                    .on_click(move |_, window, cx| {
                        let app = app_rename.clone();
                        let _ = app.update(cx, |this, cx| this.open_comm_rename_dialog(window, cx));
                    }),
                MenuItem::new("comm.default", "设为默认")
                    .icon(LucideIcon::Check)
                    .on_click(move |_, window, cx| {
                        let app = app_default.clone();
                        let _ = app.update(cx, |this, cx| this.set_default_communicator(window, cx));
                    }),
                MenuItem::separator(),
                MenuItem::new("comm.delete", "删除当前模板")
                    .icon(LucideIcon::Trash)
                    .destructive()
                    .on_click(move |_, window, cx| {
                        let app = app_delete.clone();
                        let _ = app.update(cx, |this, cx| this.open_comm_delete_dialog(window, cx));
                    }),
            ];
            cx.new(|cx| MenuState::new(items, cx))
        };

        // 菜单：模板更多操作
        let template_more_menu = {
            let app = entity.clone();
            let items = vec![
                MenuItem::new("tpl.open-folder", "打开模板文件夹")
                    .icon(LucideIcon::FolderOpen)
                    .on_click(move |_, _, cx| {
                        let app = app.clone();
                        let _ = app.update(cx, |this, cx| {
                            let path = this.paths.templates_dir();
                            let _ = open_path_with_system(&path);
                            cx.notify();
                        });
                    }),
                MenuItem::new("tpl.refresh", "刷新模板列表")
                    .icon(LucideIcon::RefreshCw)
                    .on_click({
                        let app = entity.clone();
                        move |_, window, cx| {
                            let app = app.clone();
                            let _ = app.update(cx, |this, cx| {
                                this.refresh_templates(window, cx);
                                this.toast("已刷新", "模板列表已更新", cx);
                            });
                        }
                    }),
            ];
            cx.new(|cx| MenuState::new(items, cx))
        };

        // 每个任务的操作菜单
        let mut task_menus = HashMap::new();
        for task in tasks.iter() {
            let menu = build_task_menu(&entity, task, &paths, cx);
            task_menus.insert(task.dic_name.clone(), menu);
        }

        let mut root = Self {
            paths,
            engine: engine.clone(),
            config,
            pane: Pane::Translate,
            tasks,
            completed,
            active_task: None,
            pending_remove: None,
            logs: startup_logs,
            log_scroll: ScrollHandle::new(),
            model_status: if engine.is_model_loaded() {
                ModelStatus::Loaded {
                    port: engine.llama_port().unwrap_or(0),
                }
            } else {
                ModelStatus::Unloaded
            },
            comm_templates,
            comm_current,
            comm_form,
            comm_saved,
            comm_inputs,
            comm_select,
            model_more_menu,
            manual_input,
            manual_language: TargetLanguage::Chinese,
            manual_translating: false,
            manual_request_id: 0,
            manual_result: String::new(),
            manual_error: None,
            manual_system_prompt: system_prompt,
            manual_user_prompt: user_prompt,
            manual_params,
            manual_copied: None,
            template_configs,
            template_dics,
            template_form,
            template_history_input,
            template_select,
            template_dic_select,
            template_prompt_select,
            template_replace_select,
            template_clean_select,
            template_verify_select,
            template_more_menu,
            settings_form,
            settings_failed_times,
            settings_workers,
            settings_select_mtool,
            settings_select_tpp,
            settings_select_srt,
            settings_select_txt,
            dialog: None,
            toasts,
            toast_seq: 0,
            task_menus,
            new_task_menu,
            _subscriptions: Vec::new(),
        };

        if !root.config.agreed_statement {
            root.dialog = Some(DialogState::Statement);
        }

        // 订阅选择器事件
        root.subscribe_selects(window, cx);

        // 绑定手动翻译快捷键（仅在手动词输入上下文生效）
        #[cfg(target_os = "macos")]
        let manual_shortcut = "cmd-enter";
        #[cfg(not(target_os = "macos"))]
        let manual_shortcut = "ctrl-enter";
        cx.bind_keys([KeyBinding::new(
            manual_shortcut,
            ManualTranslate,
            Some("ManualInput"),
        )]);

        // 启动时自动加载本地模型
        if root.comm_form.communicator_type == CommunicatorType::Llama
            && root.comm_form.auto_load_model
        {
            root.model_status = ModelStatus::Loading;
            engine.load_model(root.comm_form.clone());
        }

        // 事件泵
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this
                    .update(cx, |root, cx| root.handle_engine_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        root
    }

    #[allow(irrefutable_let_patterns)]
    fn subscribe_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sub = cx.subscribe_in(&self.comm_select, window, |this, _, event, window, cx| {
            if let SelectEvent::Change(Some(value)) = event {
                this.on_comm_selected(value.to_string(), window, cx);
            }
        });
        self._subscriptions.push(sub);

        let sub = cx.subscribe_in(&self.template_select, window, |this, _, event, window, cx| {
            if let SelectEvent::Change(Some(value)) = event {
                this.load_template_form(value.to_string(), window, cx);
                cx.notify();
            }
        });
        self._subscriptions.push(sub);

        let sub = cx.subscribe_in(&self.template_dic_select, window, |this, _, event, window, cx| {
            if let SelectEvent::Change(Some(value)) = event {
                this.template_form.template_dic = Some(value.to_string());
                this.on_template_dic_changed(window, cx);
                cx.notify();
            }
        });
        self._subscriptions.push(sub);

        let sub = cx.subscribe_in(&self.template_prompt_select, window, |this, _, event, _, cx| {
            if let SelectEvent::Change(value) = event {
                this.template_form.prompt_template = value.as_ref().map(|v| v.to_string());
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        let sub = cx.subscribe_in(&self.template_replace_select, window, |this, _, event, _, cx| {
            if let SelectEvent::Change(value) = event {
                this.template_form.replace_template = value.as_ref().map(|v| v.to_string());
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        let sub = cx.subscribe_in(&self.template_clean_select, window, |this, _, event, _, cx| {
            if let SelectEvent::Change(value) = event {
                this.template_form.clean_template = value.as_ref().map(|v| v.to_string());
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        let sub = cx.subscribe_in(&self.template_verify_select, window, |this, _, event, _, cx| {
            if let SelectEvent::Change(value) = event {
                this.template_form.verification_template = value.as_ref().map(|v| v.to_string());
                cx.notify();
            }
        });
        self._subscriptions.push(sub);

        let sub = cx.subscribe_in(&self.settings_select_mtool, window, |this, _, event, _, cx| {
            if let SelectEvent::Change(value) = event {
                this.settings_form.default_template_mtool = value.as_ref().map(|v| v.to_string());
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        let sub = cx.subscribe_in(&self.settings_select_tpp, window, |this, _, event, _, cx| {
            if let SelectEvent::Change(value) = event {
                this.settings_form.default_template_tpp = value.as_ref().map(|v| v.to_string());
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        let sub = cx.subscribe_in(&self.settings_select_srt, window, |this, _, event, _, cx| {
            if let SelectEvent::Change(value) = event {
                this.settings_form.default_template_srt = value.as_ref().map(|v| v.to_string());
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        let sub = cx.subscribe_in(&self.settings_select_txt, window, |this, _, event, _, cx| {
            if let SelectEvent::Change(value) = event {
                this.settings_form.default_template_txt = value.as_ref().map(|v| v.to_string());
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
    }

    // ===== 日志 / 提示 =====

    pub fn log(&mut self, message: impl Into<String>) {
        self.logs.push_back(message.into());
        while self.logs.len() > 400 {
            self.logs.pop_front();
        }
        self.log_scroll.scroll_to_bottom();
    }

    pub fn toast(&mut self, title: impl Into<String>, description: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq += 1;
        let id = format!("toast-{}", self.toast_seq);
        let notice = Notice::new(title.into())
            .description(description.into())
            .timeout(Duration::from_secs(5));
        self.toasts.update(cx, |state, cx| {
            state.push(id, notice, cx);
        });
    }

    pub fn error_toast(&mut self, title: impl Into<String>, err: &AppError, cx: &mut Context<Self>) {
        self.log(format!("[{}]{}", now_str(), err.log_line()));
        self.toast(title, err.message(), cx);
    }

    pub fn save_app_config(&mut self) {
        if let Err(err) = save_json(&self.paths.config_path(), &self.config) {
            self.log(format!("[{}]保存基础配置失败: {}", now_str(), err.message()));
        }
    }

    // ===== 任务配置持久化 =====

    pub fn save_task_config(&self, dic: &str) {
        let task = self
            .tasks
            .iter()
            .chain(self.completed.iter())
            .find(|t| t.dic_name == dic);
        if let Some(task) = task {
            let path = self.paths.task_dir(dic).join("配置文件.json");
            if let Err(err) = save_json(&path, &task.config) {
                let _ = err;
            }
        }
    }

    // ===== 模板 / 加载器列表刷新 =====

    pub fn refresh_templates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.template_dics = scan_template_dics(&self.paths);
        self.template_configs = scan_template_configs(&self.paths);
        // 同步各选择器
        update_select(
            &self.template_select,
            self.template_configs.clone(),
            self.template_select.read(cx).value().map(|s| s.to_string()).as_deref(),
            window,
            cx,
        );
        let configs = self.template_configs.clone();
        for (select, value) in [
            (&self.settings_select_mtool, &self.settings_form.default_template_mtool),
            (&self.settings_select_tpp, &self.settings_form.default_template_tpp),
            (&self.settings_select_srt, &self.settings_form.default_template_srt),
            (&self.settings_select_txt, &self.settings_form.default_template_txt),
        ] {
            let value = value.clone().filter(|v| configs.contains(v));
            update_select(select, configs.clone(), value.as_deref(), window, cx);
        }
        self.sync_template_selects(window, cx);
    }

    pub fn refresh_communicators(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.comm_templates = scan_communicators(&self.paths);
        let current = self
            .comm_current
            .clone()
            .filter(|n| self.comm_templates.contains(n))
            .or_else(|| self.comm_templates.first().cloned());
        self.comm_current = current.clone();
        update_select(
            &self.comm_select,
            self.comm_templates.clone(),
            current.as_deref(),
            window,
            cx,
        );
    }

    pub fn sync_comm_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.comm_form.clone();
        set_input(&self.comm_inputs.model_path, &form.model_path, window, cx);
        set_input(&self.comm_inputs.context_size, &form.context_size.to_string(), window, cx);
        set_input(&self.comm_inputs.gpu_layers, &form.gpu_layer_count.to_string(), window, cx);
        set_input(&self.comm_inputs.server_url, &form.server_url, window, cx);
        set_input(&self.comm_inputs.api_key, &form.api_key, window, cx);
        set_input(&self.comm_inputs.model, &form.model, window, cx);
        set_input(&self.comm_inputs.extended_params, &form.extended_params, window, cx);
    }

    pub fn read_comm_form(&mut self, cx: &App) {
        self.comm_form.model_path = self.comm_inputs.model_path.read(cx).value().to_string();
        if let Ok(v) = self.comm_inputs.context_size.read(cx).value().trim().parse::<u32>() {
            self.comm_form.context_size = v;
        }
        if let Ok(v) = self.comm_inputs.gpu_layers.read(cx).value().trim().parse::<i32>() {
            self.comm_form.gpu_layer_count = v;
        }
        self.comm_form.server_url = self.comm_inputs.server_url.read(cx).value().to_string();
        self.comm_form.api_key = self.comm_inputs.api_key.read(cx).value().to_string();
        self.comm_form.model = self.comm_inputs.model.read(cx).value().to_string();
        self.comm_form.extended_params = self.comm_inputs.extended_params.read(cx).value().to_string();
    }

    pub fn on_comm_selected(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.comm_current = Some(name.clone());
        match load_json::<CommunicatorConfig>(&self.paths.communicator_file(&name)) {
            Ok(cfg) => {
                self.comm_form = cfg.clone();
                self.comm_saved = cfg;
                self.sync_comm_inputs(window, cx);
            }
            Err(err) => {
                self.error_toast("加载配置失败", &err, cx);
            }
        }
        cx.notify();
    }

    // ===== 模板表单 =====

    pub fn sync_template_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dic_names: Vec<String> = self.template_dics.iter().map(|d| d.name.clone()).collect();
        update_select(
            &self.template_dic_select,
            dic_names,
            self.template_form.template_dic.as_deref(),
            window,
            cx,
        );
        let (prompt, replace, clean, verify) =
            template_file_names(&self.template_dics, self.template_form.template_dic.as_deref());
        update_select(
            &self.template_prompt_select,
            prompt,
            self.template_form.prompt_template.as_deref(),
            window,
            cx,
        );
        update_select(
            &self.template_replace_select,
            replace,
            self.template_form.replace_template.as_deref(),
            window,
            cx,
        );
        update_select(
            &self.template_clean_select,
            clean,
            self.template_form.clean_template.as_deref(),
            window,
            cx,
        );
        update_select(
            &self.template_verify_select,
            verify,
            self.template_form.verification_template.as_deref(),
            window,
            cx,
        );
    }

    pub fn on_template_dic_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (prompt, replace, clean, verify) =
            template_file_names(&self.template_dics, self.template_form.template_dic.as_deref());
        if let Some(v) = &self.template_form.prompt_template {
            if !prompt.contains(v) {
                self.template_form.prompt_template = None;
            }
        }
        if let Some(v) = &self.template_form.replace_template {
            if !replace.contains(v) {
                self.template_form.replace_template = None;
            }
        }
        if let Some(v) = &self.template_form.clean_template {
            if !clean.contains(v) {
                self.template_form.clean_template = None;
            }
        }
        if let Some(v) = &self.template_form.verification_template {
            if !verify.contains(v) {
                self.template_form.verification_template = None;
            }
        }
        self.sync_template_selects(window, cx);
    }

    pub fn load_template_form(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let mut form = load_json::<DefaultTemplateConfig>(&self.paths.template_config_file(&name))
            .unwrap_or_else(|_| DefaultTemplateConfig::ui_default());
        form.clamp();
        self.template_form = form;
        set_input(
            &self.template_history_input,
            &self.template_form.history_count.to_string(),
            window,
            cx,
        );
        update_select(
            &self.template_select,
            self.template_configs.clone(),
            Some(name.as_str()),
            window,
            cx,
        );
        self.sync_template_selects(window, cx);
    }

    pub fn read_template_form(&mut self, cx: &App) {
        if let Ok(v) = self.template_history_input.read(cx).value().trim().parse::<i32>() {
            self.template_form.history_count = v;
        }
        self.template_form.template_dic = self
            .template_dic_select
            .read(cx)
            .value()
            .map(|s| s.to_string());
        self.template_form.prompt_template = self
            .template_prompt_select
            .read(cx)
            .value()
            .map(|s| s.to_string());
        self.template_form.replace_template = self
            .template_replace_select
            .read(cx)
            .value()
            .map(|s| s.to_string());
        self.template_form.clean_template = self
            .template_clean_select
            .read(cx)
            .value()
            .map(|s| s.to_string());
        self.template_form.verification_template = self
            .template_verify_select
            .read(cx)
            .value()
            .map(|s| s.to_string());
        self.template_form.clamp();
    }

    pub fn save_template_form(&mut self, cx: &mut Context<Self>) {
        self.read_template_form(cx);
        let Some(name) = self.template_select.read(cx).value().map(|s| s.to_string()) else {
            self.toast("提示", "当前没有可保存的翻译模板", cx);
            return;
        };
        let form = self.template_form.clone();
        if let Err(err) = save_json(&self.paths.template_config_file(&name), &form) {
            self.error_toast("保存失败", &err, cx);
            return;
        }
        self.log(format!("[{}]已保存翻译模板[{name}]", now_str()));
        self.toast("保存成功", format!("翻译模板[{name}]已保存"), cx);
    }

    // ===== 设置 =====

    pub fn read_settings_form(&mut self, cx: &App) {
        self.settings_form.default_template_mtool = self
            .settings_select_mtool
            .read(cx)
            .value()
            .map(|s| s.to_string());
        self.settings_form.default_template_tpp = self
            .settings_select_tpp
            .read(cx)
            .value()
            .map(|s| s.to_string());
        self.settings_form.default_template_srt = self
            .settings_select_srt
            .read(cx)
            .value()
            .map(|s| s.to_string());
        self.settings_form.default_template_txt = self
            .settings_select_txt
            .read(cx)
            .value()
            .map(|s| s.to_string());
        if let Ok(v) = self.settings_failed_times.read(cx).value().trim().parse::<i32>() {
            self.settings_form.translate_failed_times = v.clamp(0, 20);
        }
        if let Ok(v) = self.settings_workers.read(cx).value().trim().parse::<i32>() {
            self.settings_form.max_workers = v.clamp(1, 64);
        }
    }

    pub fn apply_settings(&mut self, cx: &mut Context<Self>) {
        self.read_settings_form(cx);
        self.config.set = self.settings_form.clone();
        self.save_app_config();
        self.toast("设置已应用", "默认模板与翻译选项已保存", cx);
    }

    // ===== 任务操作 =====

    pub fn find_task(&self, dic: &str) -> Option<&TaskView> {
        self.tasks.iter().find(|t| t.dic_name == dic)
    }

    pub fn find_task_mut(&mut self, dic: &str) -> Option<&mut TaskView> {
        self.tasks.iter_mut().find(|t| t.dic_name == dic)
    }

    pub fn rebuild_task_menu(&mut self, dic: &str, cx: &mut Context<Self>) {
        let Some(task) = self.find_task(dic).cloned() else {
            self.task_menus.remove(dic);
            return;
        };
        let entity = cx.entity();
        let items = task_menu_items(&entity, &task, &self.paths);
        if let Some(menu) = self.task_menus.get(dic) {
            menu.update(cx, |state, cx| state.set_items(items, cx));
        } else {
            let menu = cx.new(|cx| MenuState::new(items, cx));
            self.task_menus.insert(dic.to_string(), menu);
        }
    }

    pub fn pick_task_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files = rfd::FileDialog::new()
            .set_title("请选择待翻译的文本文件")
            .add_filter("待翻译文件 (*.json;*.txt;*.srt)", &["json", "txt", "srt"])
            .pick_files();
        let Some(files) = files else {
            return;
        };
        for path in files {
            if let Err(err) = self.create_task_from_path(&path, None, window, cx) {
                self.error_toast("创建任务失败", &err, cx);
            }
        }
        cx.notify();
    }

    pub fn pick_task_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = rfd::FileDialog::new()
            .set_title("请选择 Translator++ 导出的包含 csv 文件的文件夹")
            .pick_folder()
        else {
            return;
        };
        if let Err(err) = self.create_task_from_path(&folder, Some(TranslateType::Tpp), window, cx) {
            self.error_toast("创建任务失败", &err, cx);
        }
        cx.notify();
    }

    pub fn create_task_from_path(
        &mut self,
        path: &Path,
        forced_type: Option<TranslateType>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), AppError> {
        let ty = forced_type.unwrap_or_else(|| {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            TranslateType::from_extension(&format!(".{ext}"))
        });
        if ty == TranslateType::Unknow {
            return Err(AppError::known("不支持的文件类型，仅支持 json / srt / txt 文件或 Translator++ 的 csv 文件夹"));
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| AppError::known("无效的文件路径"))?
            .to_string();
        let input = load_input(path, ty)?;
        if matches!(ty, TranslateType::Tpp) && ai_translator::data::input_count(&input) == 0 {
            return Err(AppError::known(
                "无效的文件夹，请确保是Translator++导出的包含csv文件的文件夹",
            ));
        }
        let dic_name = generate_dic_name();
        let dir = self.paths.task_dir(&dic_name);
        fs::create_dir_all(&dir).map_err(|e| AppError::known(format!("创建任务目录失败: {e}")))?;
        if let Err(err) = save_source_from_input(&self.paths, &dic_name, ty, &input) {
            let _ = fs::remove_dir_all(&dir);
            return Err(err);
        }
        let template_config = self
            .config
            .set
            .default_template_for(ty)
            .filter(|name| self.template_configs.iter().any(|n| n == name))
            .map(|s| s.to_string());
        let config = TaskConfig {
            file_name: file_name.clone(),
            template_config,
            translate_type: ty,
            progress: 0.0,
            replaces: Default::default(),
            state: TaskState::Initialized,
        };
        save_json(&dir.join("配置文件.json"), &config)?;
        let task = TaskView::new(dic_name.clone(), config);
        let entity = cx.entity();
        let menu = build_task_menu(&entity, &task, &self.paths, cx);
        self.task_menus.insert(dic_name.clone(), menu);
        self.tasks.push(task);
        self.log(format!(
            "[{}]已添加任务[{file_name}]，共 {} 条待翻译数据",
            now_str(),
            ai_translator::data::input_count(&input)
        ));
        self.pane = Pane::Translate;
        let _ = window;
        Ok(())
    }

    pub fn start_all(&mut self, cx: &mut Context<Self>) {
        if self.tasks.is_empty() {
            return;
        }
        if self.comm_form.communicator_type == CommunicatorType::Llama
            && !self.engine.is_model_loaded()
        {
            self.toast("提示", "请先加载模型！", cx);
            return;
        }
        let dics: Vec<String> = self
            .tasks
            .iter()
            .filter(|t| {
                matches!(
                    t.config.state,
                    TaskState::Initialized | TaskState::Pause | TaskState::WaitTranslate
                )
            })
            .map(|t| t.dic_name.clone())
            .collect();
        for dic in dics {
            self.start_task(&dic, cx);
        }
        cx.notify();
    }

    pub fn pause_all(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.active_task.clone() {
            let mut changed: Vec<String> = Vec::new();
            for task in &mut self.tasks {
                if task.dic_name != active
                    && matches!(task.config.state, TaskState::Initialized | TaskState::WaitTranslate)
                {
                    task.config.state = TaskState::Pause;
                    changed.push(task.dic_name.clone());
                }
            }
            for dic in &changed {
                self.save_task_config(dic);
                self.rebuild_task_menu(dic, cx);
            }
            self.pause_task(&active, cx);
        } else {
            for task in &mut self.tasks {
                if matches!(task.config.state, TaskState::Initialized | TaskState::WaitTranslate) {
                    task.config.state = TaskState::Pause;
                }
            }
            self.save_all_unfinished_configs();
        }
        cx.notify();
    }

    fn save_all_unfinished_configs(&self) {
        for task in &self.tasks {
            let path = self.paths.task_dir(&task.dic_name).join("配置文件.json");
            let _ = save_json(&path, &task.config);
        }
    }

    pub fn start_task(&mut self, dic: &str, cx: &mut Context<Self>) {
        let Some(idx) = self.tasks.iter().position(|t| t.dic_name == dic) else {
            return;
        };
        let state = self.tasks[idx].config.state;
        if self.active_task.is_some() {
            if matches!(state, TaskState::Initialized | TaskState::Pause) {
                self.tasks[idx].config.state = TaskState::WaitTranslate;
                self.save_task_config(dic);
                self.rebuild_task_menu(dic, cx);
                cx.notify();
            }
            return;
        }
        if self.comm_form.communicator_type == CommunicatorType::Llama
            && !self.engine.is_model_loaded()
        {
            self.toast("提示", "请先加载模型！", cx);
            return;
        }
        // 任务目录是否还存在
        if !self.paths.task_dir(dic).is_dir() {
            self.log(format!(
                "[{}]未找到文件夹错误:任务[{}]文件夹已被删除，此任务将被删除",
                now_str(),
                self.tasks[idx].config.file_name
            ));
            self.remove_task_now(dic, cx);
            return;
        }
        let Some(template_name) = self.tasks[idx].config.template_config.clone() else {
            self.toast("提示", "请先配置翻译模板！", cx);
            return;
        };
        match load_template_bundle(&self.paths, &template_name) {
            Ok(bundle) => {
                let mut replaces = bundle.replaces.clone();
                for (k, v) in &self.tasks[idx].config.replaces {
                    replaces.insert(k.clone(), v.clone());
                }
                let job = TaskJob {
                    dic_name: dic.to_string(),
                    file_name: self.tasks[idx].config.file_name.clone(),
                    translate_type: self.tasks[idx].config.translate_type,
                    template: bundle.config,
                    replaces,
                    example: bundle.example,
                    clean_rule: bundle.clean_rule,
                    verification_rule: bundle.verification_rule,
                    communicator: self.comm_form.clone(),
                    translate_failed_again: self.settings_form.translate_failed_again,
                    translate_failed_times: self.settings_form.translate_failed_times,
                    disable_thinking: self.settings_form.disable_thinking,
                    max_workers: self.settings_form.max_workers.clamp(1, 64) as usize,
                };
                self.active_task = Some(dic.to_string());
                self.tasks[idx].config.state = TaskState::Translating;
                self.tasks[idx].speed = 0.0;
                self.save_task_config(dic);
                self.rebuild_task_menu(dic, cx);
                self.engine.start_task(job);
            }
            Err(err) => {
                if matches!(err, AppError::DicNotFound(_)) {
                    self.log(format!("[{}]{}", now_str(), err.log_line()));
                    self.remove_task_now(dic, cx);
                } else {
                    self.error_toast("无法开始翻译", &err, cx);
                }
            }
        }
        cx.notify();
    }

    pub fn pause_task(&mut self, dic: &str, cx: &mut Context<Self>) {
        let Some(idx) = self.tasks.iter().position(|t| t.dic_name == dic) else {
            return;
        };
        let state = self.tasks[idx].config.state;
        match state {
            TaskState::Translating | TaskState::Cleaning => {
                self.tasks[idx].config.state = TaskState::WaitPause;
                self.engine.cancel_task(dic);
            }
            TaskState::WaitPause | TaskState::Pause => return,
            _ => {
                self.tasks[idx].config.state = TaskState::Pause;
            }
        }
        self.save_task_config(dic);
        self.rebuild_task_menu(dic, cx);
        cx.notify();
    }

    pub fn remove_task_now(&mut self, dic: &str, cx: &mut Context<Self>) {
        let file_name = self
            .find_task(dic)
            .map(|t| t.config.file_name.clone())
            .or_else(|| {
                self.completed
                    .iter()
                    .find(|t| t.dic_name == dic)
                    .map(|t| t.config.file_name.clone())
            })
            .unwrap_or_else(|| dic.to_string());
        let dir = self.paths.task_dir(dic);
        if dir.exists() {
            if let Err(err) = fs::remove_dir_all(&dir) {
                self.log(format!("[{}]删除任务目录失败: {}", now_str(), err));
            }
        }
        self.tasks.retain(|t| t.dic_name != dic);
        self.completed.retain(|t| t.dic_name != dic);
        self.task_menus.remove(dic);
        if self.active_task.as_deref() == Some(dic) {
            self.active_task = None;
        }
        if self.pending_remove.as_deref() == Some(dic) {
            self.pending_remove = None;
        }
        self.log(format!("[{}]已删除任务[{file_name}]", now_str()));
        cx.notify();
    }

    pub fn request_remove_task(&mut self, dic: &str, cx: &mut Context<Self>) {
        let file_name = self
            .find_task(dic)
            .map(|t| t.config.file_name.clone())
            .or_else(|| {
                self.completed
                    .iter()
                    .find(|t| t.dic_name == dic)
                    .map(|t| t.config.file_name.clone())
            });
        let Some(file_name) = file_name else {
            return;
        };
        self.dialog = Some(DialogState::ConfirmRemove {
            dic: dic.to_string(),
            file_name,
            checked: false,
        });
        cx.notify();
    }

    pub fn confirm_remove_task(&mut self, dic: &str, cx: &mut Context<Self>) {
        let is_active = self.active_task.as_deref() == Some(dic);
        let state = self.find_task(dic).map(|t| t.config.state);
        if is_active
            && matches!(
                state,
                Some(TaskState::Translating | TaskState::Cleaning | TaskState::WaitPause)
            )
        {
            if let Some(task) = self.find_task_mut(dic) {
                task.config.state = TaskState::WaitPause;
            }
            self.pending_remove = Some(dic.to_string());
            self.engine.cancel_task(dic);
            self.save_task_config(dic);
            self.rebuild_task_menu(dic, cx);
        } else {
            self.remove_task_now(dic, cx);
        }
    }

    pub fn request_remove_all_completed(&mut self, cx: &mut Context<Self>) {
        if self.completed.is_empty() {
            return;
        }
        self.dialog = Some(DialogState::ConfirmRemoveAll { checked: false });
        cx.notify();
    }

    pub fn remove_all_completed(&mut self, cx: &mut Context<Self>) {
        let dics: Vec<String> = self.completed.iter().map(|t| t.dic_name.clone()).collect();
        for dic in dics {
            self.remove_task_now(&dic, cx);
        }
        cx.notify();
    }

    pub fn open_task_folder(&mut self, dic: &str, cx: &mut Context<Self>) {
        let dir = self.paths.task_dir(dic);
        if !dir.is_dir() {
            let file_name = self
                .find_task(dic)
                .map(|t| t.config.file_name.clone())
                .unwrap_or_else(|| dic.to_string());
            self.log(format!(
                "[{}]未找到文件夹错误:任务[{file_name}]文件夹已被删除，无法打开文件夹，此任务将被删除",
                now_str()
            ));
            self.remove_task_now(dic, cx);
            return;
        }
        if let Err(err) = open_path_with_system(&dir) {
            self.log(format!("[{}]打开文件夹失败: {err}", now_str()));
        }
        cx.notify();
    }

    pub fn merge_task_action(&mut self, dic: &str, cx: &mut Context<Self>) {
        let Some(task) = self.find_task(dic) else {
            return;
        };
        let ty = task.config.translate_type;
        let file_name = task.config.file_name.clone();
        if !self.paths.task_dir(dic).is_dir() {
            self.log(format!(
                "[{}]未找到文件夹错误:任务[{file_name}]文件夹已被删除，此任务将被删除",
                now_str()
            ));
            self.remove_task_now(dic, cx);
            return;
        }
        if has_failed_data(&self.paths, dic, ty) {
            self.dialog = Some(DialogState::ConfirmMergeFailed {
                dic: dic.to_string(),
                file_name,
            });
            cx.notify();
            return;
        }
        self.do_merge_task(dic, cx);
    }

    pub fn do_merge_task(&mut self, dic: &str, cx: &mut Context<Self>) {
        let Some(task) = self.find_task(dic) else {
            return;
        };
        let ty = task.config.translate_type;
        let file_name = task.config.file_name.clone();
        self.log(format!("[{}]开始合并翻译文件", now_str()));
        if let Some(task) = self.find_task_mut(dic) {
            task.config.state = TaskState::Merging;
        }
        self.save_task_config(dic);
        match merge_task(&self.paths, dic, &file_name, ty) {
            Ok(()) => {
                if let Some(pos) = self.tasks.iter().position(|t| t.dic_name == dic) {
                    let mut task = self.tasks.remove(pos);
                    task.config.state = TaskState::Completed;
                    task.config.progress = 100.0;
                    task.speed = 0.0;
                    self.save_task_config(&task.dic_name);
                    self.task_menus.remove(dic);
                    self.completed.push(task);
                }
                self.log(format!("[{}]翻译完成", now_str()));
                self.toast("合并完成", format!("[{file_name}] 已生成合并结果"), cx);
            }
            Err(err) => {
                if let Some(task) = self.find_task_mut(dic) {
                    task.config.state = TaskState::WaitMerge;
                }
                self.save_task_config(dic);
                self.error_toast("合并失败", &err, cx);
            }
        }
        cx.notify();
    }

    pub fn retranslate_failed(&mut self, dic: &str, cx: &mut Context<Self>) {
        if self.comm_form.communicator_type == CommunicatorType::Llama
            && !self.engine.is_model_loaded()
        {
            self.toast("提示", "请先加载模型！", cx);
            return;
        }
        let Some(task) = self.find_task(dic) else {
            return;
        };
        let ty = task.config.translate_type;
        let failed_path = self.paths.data_file(dic, ty, GenerateFileType::Failed);
        if failed_path.exists() {
            if let Err(err) = fs::remove_file(&failed_path) {
                self.error_toast(
                    "重翻失败",
                    &AppError::file_save(format!("删除翻译失败文件失败: {err}")),
                    cx,
                );
                return;
            }
        }
        if let Some(task) = self.find_task_mut(dic) {
            task.config.state = TaskState::Pause;
        }
        self.save_task_config(dic);
        self.start_task(dic, cx);
    }

    // ===== 引擎事件 =====

    pub fn handle_engine_event(&mut self, event: EngineEvent, cx: &mut Context<Self>) {
        match event {
            EngineEvent::Log(line) => {
                self.log(line);
            }
            EngineEvent::TaskState {
                dic,
                state,
                progress,
                speed,
            } => {
                let mut changed = false;
                if let Some(task) = self.find_task_mut(&dic) {
                    if task.config.state != state {
                        task.config.state = state;
                        changed = true;
                    }
                    if let Some(p) = progress {
                        task.config.progress = p.clamp(0.0, 100.0);
                    }
                    if let Some(s) = speed {
                        task.speed = s;
                    }
                }
                self.save_task_config(&dic);
                if changed {
                    self.rebuild_task_menu(&dic, cx);
                }
            }
            EngineEvent::TaskFinished { dic, outcome } => {
                self.on_task_finished(dic, outcome, cx);
            }
            EngineEvent::ModelStatus(status) => {
                match &status {
                    ModelStatus::Loading => {
                        self.model_status = ModelStatus::Loading;
                    }
                    ModelStatus::Loaded { .. } => {
                        self.model_status = status.clone();
                    }
                    ModelStatus::Unloaded => {
                        self.model_status = ModelStatus::Unloaded;
                    }
                    ModelStatus::Error(message) => {
                        self.model_status = ModelStatus::Error(message.clone());
                        self.toast("模型加载失败", message.clone(), cx);
                    }
                }
                cx.notify();
            }
            EngineEvent::ManualFinished { id, result } => {
                self.on_manual_finished(id, result, cx);
            }
        }
        cx.notify();
    }

    fn on_task_finished(&mut self, dic: String, outcome: TaskOutcome, cx: &mut Context<Self>) {
        if self.pending_remove.as_deref() == Some(dic.as_str()) {
            self.pending_remove = None;
            self.active_task = None;
            self.remove_task_now(&dic, cx);
            return;
        }
        let mut user_pause = false;
        match outcome {
            TaskOutcome::Completed => {
                if let Some(task) = self.find_task_mut(&dic) {
                    task.config.state = TaskState::Completed;
                    task.config.progress = 100.0;
                    task.speed = 0.0;
                }
                self.save_task_config(&dic);
                if let Some(pos) = self.tasks.iter().position(|t| t.dic_name == dic) {
                    let task = self.tasks.remove(pos);
                    self.task_menus.remove(&dic);
                    self.completed.push(task);
                }
                self.active_task = None;
            }
            TaskOutcome::NeedMerge => {
                if let Some(task) = self.find_task_mut(&dic) {
                    task.config.state = TaskState::WaitMerge;
                    task.speed = 0.0;
                }
                self.save_task_config(&dic);
                self.rebuild_task_menu(&dic, cx);
                self.active_task = None;
                self.toast(
                    "需要处理",
                    "翻译完成，但存在翻译失败的内容，请手动翻译后合并",
                    cx,
                );
            }
            TaskOutcome::Paused { message } => {
                user_pause = message.starts_with("按下暂停按钮");
                if let Some(task) = self.find_task_mut(&dic) {
                    task.config.state = TaskState::Pause;
                    task.speed = 0.0;
                }
                self.save_task_config(&dic);
                self.rebuild_task_menu(&dic, cx);
                self.active_task = None;
                if !user_pause {
                    self.toast("翻译暂停", message, cx);
                }
            }
        }
        self.after_task_stopped(user_pause, cx);
    }

    fn after_task_stopped(&mut self, user_pause: bool, cx: &mut Context<Self>) {
        if let Some(next) = self
            .tasks
            .iter()
            .find(|t| t.config.state == TaskState::WaitTranslate)
            .map(|t| t.dic_name.clone())
        {
            self.start_task(&next, cx);
            return;
        }
        if self.settings_form.auto_shutdown && !user_pause {
            self.log(format!("[{}]全部任务结束，执行自动关机", now_str()));
            let _ = std::process::Command::new("shutdown")
                .args(["/s", "/f", "/t", "0"])
                .spawn();
        }
    }

    // ===== 主题 =====

    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let current = UiTheme::read(cx).mode;
        let next = if current == ThemeMode::Dark {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        let appearance = if next == ThemeMode::Dark {
            Appearance::Dark
        } else {
            Appearance::Light
        };
        UiTheme::set_appearance(cx, appearance);
        self.config.appearance = Some(match appearance {
            Appearance::Dark => "dark".to_string(),
            _ => "light".to_string(),
        });
        self.save_app_config();
        cx.notify();
    }

    // ===== 手动翻译动作 =====

    pub fn set_manual_language(&mut self, lang: TargetLanguage, cx: &mut Context<Self>) {
        if self.manual_language == lang {
            return;
        }
        self.manual_language = lang;
        let (system, user) = lang.defaults();
        self.manual_system_prompt = system;
        self.manual_user_prompt = user;
        cx.notify();
    }

    pub fn run_manual_translate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.manual_translating {
            return;
        }
        if self.active_task.is_some() {
            self.toast("提示", "手动翻译会和翻译任务抢占翻译资源，请先暂停翻译任务", cx);
            return;
        }
        if self.comm_form.communicator_type == CommunicatorType::Llama
            && !self.engine.is_model_loaded()
        {
            self.toast("提示", "请先加载模型！", cx);
            return;
        }
        let input = self.manual_input.read(cx).value().to_string();
        if input.trim().is_empty() {
            self.toast("提示", "请输入需要翻译的文本", cx);
            return;
        }
        let _ = window;
        self.manual_error = None;
        self.manual_translating = true;
        self.manual_result.clear();
        let id = self.engine.allocate_manual_id();
        self.manual_request_id = id;
        self.engine.translate_manual(ManualRequest {
            id,
            input,
            system_prompt: self.manual_system_prompt.clone(),
            user_prompt: self.manual_user_prompt.clone(),
            params: self.manual_params.clone(),
            communicator: self.comm_form.clone(),
            disable_thinking: self.settings_form.disable_thinking,
        });
        cx.notify();
    }

    fn on_manual_finished(&mut self, id: u64, result: Result<String, String>, cx: &mut Context<Self>) {
        if id != self.manual_request_id {
            return;
        }
        self.manual_translating = false;
        match result {
            Ok(text) => {
                self.manual_result = text;
                self.manual_error = None;
            }
            Err(message) => {
                self.manual_error = Some(message.clone());
                self.toast("手动翻译失败", message, cx);
            }
        }
        cx.notify();
    }
}

impl Render for AppRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = UiTheme::read(cx).clone();
        let dark = theme.mode == ThemeMode::Dark;
        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.colors.background)
            .text_color(theme.colors.foreground)
            .font_family(theme.fonts.body.clone())
            .text_size(theme.typography.sm.size)
            .line_height(theme.typography.sm.line_height)
            .on_action(cx.listener(|this, _: &ManualTranslate, window, cx| {
                this.run_manual_translate(window, cx);
            }))
            .child(self.render_title_bar(window, cx, &theme, dark))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(self.render_sidebar(cx, &theme))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.render_header(window, cx, &theme))
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .min_w_0()
                                    .child(self.render_pane(window, cx, &theme)),
                            ),
                    ),
            );
        if let Some(dialog) = self.render_dialog(window, cx, &theme) {
            root = root.child(dialog);
        }
        root.child(self.toasts.clone())
    }
}

impl AppRoot {
    fn render_title_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
        dark: bool,
    ) -> impl IntoElement {
        let _ = dark;
        let title = div()
            .flex()
            .items_center()
            .gap(theme.space(2.))
            .child(
                gpui_kit::img(APP_ICON.clone())
                    .w(theme.space(4.5))
                    .h(theme.space(4.5)),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(theme.text(14.))
                    .child("AI Translator"),
            )
            .child(
                div()
                    .text_size(theme.typography.xs.size)
                    .text_color(theme.colors.sidebar_muted_foreground())
                    .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
            );

        let fg = theme.colors.sidebar_foreground;
        let maximized = window.is_maximized();
        let controls = div()
            .flex()
            .items_center()
            .gap(theme.space(0.5))
            .flex_shrink_0()
            .child(with_tooltip(
                "tip.window.minimize",
                "最小化",
                btn("window.minimize")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::IconSm)
                    .aria_label("最小化")
                    .on_click(cx.listener(|_, _, window, _| window.minimize_window()))
                    .child(icon(LucideIcon::Minus, 3.5, fg, theme)),
            ))
            .child(with_tooltip(
                "tip.window.maximize",
                if maximized { "还原" } else { "最大化" },
                btn("window.maximize")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::IconSm)
                    .aria_label(if maximized { "还原" } else { "最大化" })
                    .on_click(cx.listener(|_, _, window, _| window.zoom_window()))
                    .child(icon(
                        if maximized {
                            LucideIcon::Copy
                        } else {
                            LucideIcon::Square
                        },
                        3.,
                        fg,
                        theme,
                    )),
            ))
            .child(with_tooltip(
                "tip.window.close",
                "关闭",
                btn("window.close")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::IconSm)
                    .aria_label("关闭")
                    .on_click(cx.listener(|this, _, window, _| {
                        this.engine.shutdown();
                        window.remove_window();
                    }))
                    .child(icon(LucideIcon::X, 4., fg, theme)),
            ));

        div()
            .id("app.titlebar")
            .flex_shrink_0()
            .w_full()
            .h(theme.space(8.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme.colors.sidebar_border)
            .bg(theme.colors.sidebar)
            .text_color(theme.colors.sidebar_foreground)
            .font_family(theme.fonts.body.clone())
            .text_size(theme.text(13.))
            .child({
                let drag_area = div()
                    .id("app.titlebar.drag")
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .pl(theme.space(3.))
                    // Windows 下 GPUI 的 start_window_move 为空实现，交给系统标题栏拖拽区域处理
                    .window_control_area(gpui_kit::WindowControlArea::Drag);
                #[cfg(not(target_os = "windows"))]
                let drag_area = drag_area
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, window, _| {
                        window.start_window_move();
                    })
                    .on_double_click(|_, window, _| window.zoom_window());
                drag_area.child(title)
            })
            .child(div().pr(theme.space(2.)).child(controls))
    }

    /// 竖版 56px 窄导航栏：图标 + 两字短标签，悬停显示完整名称与计数。
    fn render_sidebar(&self, cx: &mut Context<Self>, theme: &UiTheme) -> impl IntoElement {
        let dark = theme.mode == ThemeMode::Dark;
        let theme_tip = if dark {
            "切换到浅色主题"
        } else {
            "切换到深色主题"
        };
        let hover_bg = theme.colors.sidebar_accent;
        let mut nav = div()
            .id("app.sidebar.nav")
            .flex()
            .flex_col()
            .items_center()
            .gap(theme.space(1.))
            .px(theme.space(1.))
            .pt(theme.space(2.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for pane in Pane::ALL {
            let selected = self.pane == pane;
            let color = if selected {
                theme.colors.sidebar_accent_foreground
            } else {
                theme.colors.sidebar_foreground
            };
            let count = match pane {
                Pane::Translate => Some(self.tasks.len()),
                Pane::Completed => Some(self.completed.len()),
                _ => None,
            };
            let tip = match count {
                Some(c) if c > 0 => format!("{}（{c}）", pane.title()),
                _ => pane.title().to_string(),
            };
            let item = div()
                .id(format!("nav.{}", pane.title()))
                .w(theme.space(12.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(theme.space(1.))
                .py(theme.space(1.5))
                .rounded(theme.radius.md)
                .cursor_pointer()
                .bg(if selected {
                    theme.colors.sidebar_accent
                } else {
                    theme.colors.sidebar
                })
                .text_color(color)
                .hover(move |style| style.bg(hover_bg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.pane = pane;
                    if pane == Pane::Templates {
                        this.refresh_templates(window, cx);
                    }
                    cx.notify();
                }))
                .child(icon(pane.icon(), 4.5, color, theme))
                .child(
                    div()
                        .text_size(theme.typography.xs.size)
                        .line_height(theme.typography.xs.line_height)
                        .font_weight(if selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(pane.short_title()),
                );
            nav = nav.child(with_tooltip(
                format!("tip.nav.{}", pane.title()),
                tip,
                item,
            ));
        }

        let footer = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(theme.space(1.))
            .py(theme.space(2.))
            .child(with_tooltip(
                "tip.sidebar.theme",
                theme_tip,
                btn("sidebar.theme")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::IconSm)
                    .aria_label("切换主题")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx)))
                    .child(icon(
                        if dark {
                            LucideIcon::Sun
                        } else {
                            LucideIcon::Moon
                        },
                        4.,
                        theme.colors.sidebar_foreground,
                        theme,
                    )),
            ))
            .child(with_tooltip(
                "tip.sidebar.about",
                "软件声明",
                btn("sidebar.about")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::IconSm)
                    .aria_label("软件声明")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = Some(DialogState::Statement);
                        cx.notify();
                    }))
                    .child(icon(
                        LucideIcon::Info,
                        4.,
                        theme.colors.sidebar_foreground,
                        theme,
                    )),
            ));

        div()
            .w(theme.space(14.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme.colors.sidebar_border)
            .bg(theme.colors.sidebar)
            .child(nav)
            .child(footer)
    }

    fn render_header(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> impl IntoElement {
        let title = div()
            .font_family(theme.fonts.heading.clone())
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(theme.typography.lg.size)
            .line_height(theme.typography.lg.line_height)
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(self.pane.title());

        let mut actions = div()
            .flex()
            .items_center()
            .gap(theme.space(1.))
            .flex_shrink_0();
        match self.pane {
            Pane::Translate => {
                actions = actions
                    .child(
                        btn("translate.start_all")
                            .variant(ButtonVariant::Outline)
                            .size(ButtonSize::Sm)
                            .label("全部开始")
                            .disabled(self.tasks.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.start_all(cx))),
                    )
                    .child(
                        btn("translate.pause_all")
                            .variant(ButtonVariant::Outline)
                            .size(ButtonSize::Sm)
                            .label("全部暂停")
                            .disabled(self.tasks.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.pause_all(cx))),
                    )
                    .child(
                        Menu::new(&self.new_task_menu, "新建任务").trigger(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme.space(1.))
                                .child(icon(
                                    LucideIcon::Plus,
                                    4.,
                                    theme.colors.foreground,
                                    theme,
                                ))
                                .child("新建任务"),
                        ),
                    );
            }
            Pane::Completed => {
                actions = actions.child(
                    btn("completed.clear")
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .label("清空已完成")
                        .disabled(self.completed.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_remove_all_completed(cx);
                        })),
                );
            }
            Pane::Manual => {
                actions = actions.child(
                    btn("manual.params")
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .label("提示词与参数")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_manual_params_dialog(window, cx);
                        })),
                );
            }
            Pane::Templates => {
                actions = actions
                    .child(
                        div()
                            .w(theme.space(40.))
                            .child(Select::new(&self.template_select).placeholder("请选择").w_full()),
                    )
                    .child(
                        btn("templates.save")
                            .size(ButtonSize::Sm)
                            .label("保存")
                            .on_click(cx.listener(|this, _, _, cx| this.save_template_form(cx))),
                    )
                    .child(
                        Menu::new(&self.template_more_menu, "更多操作").trigger(icon(
                            LucideIcon::Ellipsis,
                            4.,
                            theme.colors.foreground,
                            theme,
                        )),
                    );
            }
            Pane::Logs => {
                actions = actions.child(
                    btn("logs.clear")
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .label("清空日志")
                        .disabled(self.logs.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.logs.clear();
                            cx.notify();
                        })),
                );
            }
            Pane::Model => {
                actions = actions
                    .child(
                        div()
                            .w(theme.space(34.))
                            .child(Select::new(&self.comm_select).placeholder("请选择").w_full()),
                    )
                    .child(
                        btn("model.save")
                            .size(ButtonSize::Sm)
                            .label("保存")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_communicator_template(window, cx);
                            })),
                    )
                    .child(
                        Menu::new(&self.model_more_menu, "更多操作").trigger(icon(
                            LucideIcon::Ellipsis,
                            4.,
                            theme.colors.foreground,
                            theme,
                        )),
                    );
            }
            Pane::Settings => {
                actions = actions.child(
                    btn("settings.apply")
                        .size(ButtonSize::Sm)
                        .label("应用")
                        .on_click(cx.listener(|this, _, _, cx| this.apply_settings(cx))),
                );
            }
        }

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.space(1.5))
            .px(theme.space(3.))
            .h(theme.space(12.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.colors.border)
            .child(title)
            .child(actions)
    }

    fn render_pane(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> AnyElement {
        match self.pane {
            Pane::Translate => self.render_translate(window, cx, theme).into_any_element(),
            Pane::Completed => self.render_completed(window, cx, theme).into_any_element(),
            Pane::Manual => self.render_manual(window, cx, theme).into_any_element(),
            Pane::Templates => self.render_templates(window, cx, theme).into_any_element(),
            Pane::Logs => self.render_logs(window, cx, theme).into_any_element(),
            Pane::Model => self.render_model(window, cx, theme).into_any_element(),
            Pane::Settings => self.render_settings(window, cx, theme).into_any_element(),
        }
    }
}
