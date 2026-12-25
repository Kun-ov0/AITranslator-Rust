use super::*;

use gpuicn::progress::Progress;

pub struct CommInputs {
    pub model_path: Entity<InputState>,
    pub context_size: Entity<InputState>,
    pub gpu_layers: Entity<InputState>,
    pub server_url: Entity<InputState>,
    pub api_key: Entity<InputState>,
    pub model: Entity<InputState>,
    pub extended_params: Entity<InputState>,
}

impl CommInputs {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<AppRoot>,
        form: &CommunicatorConfig,
    ) -> Self {
        let model_path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("选择本地 GGUF 模型文件")
                .default_value(form.model_path.clone())
        });
        let context_size = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("2048")
                .default_value(form.context_size.to_string())
        });
        let gpu_layers = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("-1 表示全部")
                .default_value(form.gpu_layer_count.to_string())
        });
        let server_url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("http://127.0.0.1:5000/v1")
                .default_value(form.server_url.clone())
        });
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("sk-...")
                .default_value(form.api_key.clone())
        });
        let model = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("模型名称")
                .default_value(form.model.clone())
        });
        let extended_params = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("\"mode\":\"instruct\",\"instruction_template\":\"ChatML\"")
                .default_value(form.extended_params.clone())
        });
        Self {
            model_path,
            context_size,
            gpu_layers,
            server_url,
            api_key,
            model,
            extended_params,
        }
    }
}

impl AppRoot {
    pub(super) fn render_model(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> impl IntoElement {
        let field_label = |label: &'static str, hint: &'static str| {
            div()
                .w(theme.space(36.))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(theme.space(0.5))
                .child(label)
                .child(
                    div()
                        .text_size(theme.typography.xs.size)
                        .text_color(theme.colors.muted_foreground)
                        .child(hint),
                )
        };

        let card = |title: &'static str, desc: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(theme.space(3.))
                .p(theme.space(4.))
                .bg(theme.colors.card)
                .text_color(theme.colors.card_foreground)
                .border_1()
                .border_color(theme.colors.border)
                .rounded(theme.radius.lg)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme.space(1.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(theme.typography.xs.size)
                                .text_color(theme.colors.muted_foreground)
                                .child(desc),
                        ),
                )
        };

        // 接口类型切换
        let mode_row = div()
            .flex()
            .items_center()
            .gap(theme.space(3.))
            .child(
                div()
                    .text_color(theme.colors.muted_foreground)
                    .child("接口类型"),
            )
            .child(
                btn("comm.mode.llama")
                    .variant(if self.comm_form.communicator_type == CommunicatorType::Llama {
                        ButtonVariant::Default
                    } else {
                        ButtonVariant::Outline
                    })
                    .size(ButtonSize::Sm)
                    .label("本地模型 (GGUF)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.comm_form.communicator_type = CommunicatorType::Llama;
                        cx.notify();
                    })),
            )
            .child(
                btn("comm.mode.openai")
                    .variant(if self.comm_form.communicator_type == CommunicatorType::OpenAI {
                        ButtonVariant::Default
                    } else {
                        ButtonVariant::Outline
                    })
                    .size(ButtonSize::Sm)
                    .label("OpenAI 兼容接口")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.comm_form.communicator_type = CommunicatorType::OpenAI;
                        cx.notify();
                    })),
            );

        let mut content = div()
            .id("model.scroll")
            .size_full()
            .overflow_y_scroll()
            .p(theme.space(4.))
            .flex()
            .flex_col()
            .gap(theme.space(4.))
            .child(mode_row);

        match self.comm_form.communicator_type {
            CommunicatorType::Llama => {
                let local_card = card(
                    "本地模型",
                    "通过 llama-server 子进程运行 GGUF 模型，自动使用模型自带的对话模板。",
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.space(4.))
                        .child(field_label("模型路径", "选择本地 .gguf 模型文件"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.comm_inputs.model_path)),
                        )
                        .child(
                            btn("model.browse")
                                .variant(ButtonVariant::Outline)
                                .label("浏览")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(path) = rfd::FileDialog::new()
                                        .set_title("选择 GGUF 模型文件")
                                        .add_filter("GGUF 模型", &["gguf"])
                                        .pick_file()
                                    {
                                        let text = path.to_string_lossy().to_string();
                                        this.comm_form.model_path = text.clone();
                                        this.comm_inputs.model_path.update(cx, |state, cx| {
                                            state.set_value(text, window, cx);
                                        });
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.space(4.))
                        .child(field_label("上下文长度", "ContextSize，默认 2048"))
                        .child(div().w(theme.space(28.)).child(Input::new(&self.comm_inputs.context_size)))
                        .child(field_label("GPU 层数", "-1 表示全部卸载到 GPU"))
                        .child(div().w(theme.space(28.)).child(Input::new(&self.comm_inputs.gpu_layers))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(theme.space(4.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(theme.space(1.))
                                .child("启动时自动加载模型")
                                .child(
                                    div()
                                        .text_size(theme.typography.xs.size)
                                        .text_color(theme.colors.muted_foreground)
                                        .child("程序启动时自动按当前配置加载本地模型"),
                                ),
                        )
                        .child(
                            Switch::new("model.auto_load")
                                .aria_label("启动时自动加载模型")
                                .checked(self.comm_form.auto_load_model)
                                .on_change(cx.listener(|this, checked, _, cx| {
                                    this.comm_form.auto_load_model = *checked;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(theme.space(4.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(theme.space(1.))
                                .child("Flash Attention")
                                .child(
                                    div()
                                        .text_size(theme.typography.xs.size)
                                        .text_color(theme.colors.muted_foreground)
                                        .child("启动 llama-server 时追加 -fa 参数"),
                                ),
                        )
                        .child(
                            Switch::new("model.flash_attn")
                                .aria_label("Flash Attention")
                                .checked(self.comm_form.flash_attention)
                                .on_change(cx.listener(|this, checked, _, cx| {
                                    this.comm_form.flash_attention = *checked;
                                    cx.notify();
                                })),
                        ),
                );

                // 模型状态卡片
                let (status_color, status_text) = match &self.model_status {
                    ModelStatus::Unloaded => (theme.colors.muted_foreground, "未加载".to_string()),
                    ModelStatus::Loading => (theme.colors.info, "正在加载模型…".to_string()),
                    ModelStatus::Loaded { port } => {
                        (theme.colors.success, format!("已加载（本地服务端口 {port}）"))
                    }
                    ModelStatus::Error(msg) => (theme.colors.destructive, format!("加载失败：{msg}")),
                };
                let mut status_card = card("模型状态", "本地模型加载完成前无法开始翻译与手动翻译。")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.space(2.))
                            .child(
                                div()
                                    .size(theme.space(2.5))
                                    .rounded_full()
                                    .bg(status_color),
                            )
                            .child(
                                div()
                                    .text_color(status_color)
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(status_text),
                            ),
                    );
                if matches!(self.model_status, ModelStatus::Loading) {
                    status_card = status_card
                        .child(Progress::new("model.loading").indeterminate().label("模型加载中"));
                }
                let action_button = match &self.model_status {
                    ModelStatus::Loaded { .. } => btn("model.unload")
                        .variant(ButtonVariant::Outline)
                        .label("卸载模型")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.engine.unload_model();
                            this.model_status = ModelStatus::Unloaded;
                            cx.notify();
                        })),
                    ModelStatus::Loading => btn("model.loading")
                        .label("加载中…")
                        .disabled(true),
                    ModelStatus::Unloaded | ModelStatus::Error(_) => btn("model.load")
                        .label(if matches!(self.model_status, ModelStatus::Error(_)) {
                            "重新加载"
                        } else {
                            "加载模型"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.load_model_action(cx);
                        })),
                };
                status_card = status_card.child(div().flex().justify_end().child(action_button));

                content = content.child(local_card).child(status_card).child(
                    div()
                        .text_size(theme.typography.xs.size)
                        .text_color(theme.colors.muted_foreground)
                        .child("提示：请将 llama-server(.exe) 放在软件目录或加入 PATH；也可以切换到 OpenAI 兼容接口连接已有服务。"),
                );
            }
            CommunicatorType::OpenAI => {
                let openai_card = card(
                    "OpenAI 兼容接口",
                    "调用 /chat/completions 接口，适用于 OpenAI、llama.cpp server、LM Studio 等服务。",
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.space(4.))
                        .child(field_label("请求地址", "例如 http://127.0.0.1:5000/v1"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.comm_inputs.server_url)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.space(4.))
                        .child(field_label("API 密钥", "本地服务可留空"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.comm_inputs.api_key)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.space(4.))
                        .child(field_label("模型名称", "请求体中的 model 字段"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.comm_inputs.model)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.space(4.))
                        .child(field_label("额外参数", "原样拼接到请求 JSON 中"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.comm_inputs.extended_params)),
                        ),
                );

                content = content.child(openai_card).child(
                    div()
                        .px(theme.space(4.))
                        .py(theme.space(3.))
                        .rounded(theme.radius.md)
                        .bg(theme.colors.muted)
                        .text_color(theme.colors.muted_foreground)
                        .child("使用 OpenAI 兼容接口时无需加载模型；开始翻译前请确认服务地址可访问。"),
                );
            }
        }

        // 当前模板信息
        let is_default = self
            .comm_current
            .as_deref()
            .is_some_and(|name| self.config.default_communicator.as_deref() == Some(name));
        let mut info = div()
            .flex()
            .items_center()
            .gap(theme.space(3.))
            .child(
                div()
                    .text_color(theme.colors.muted_foreground)
                    .child("当前加载器模板"),
            )
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        self.comm_current
                            .clone()
                            .unwrap_or_else(|| "未选择".to_string()),
                    ),
            );
        if is_default {
            info = info.child(
                div()
                    .px(theme.space(2.))
                    .py(theme.space(0.5))
                    .rounded(theme.radius.sm)
                    .bg(theme.colors.primary.opacity(0.12))
                    .text_color(theme.colors.primary)
                    .text_size(theme.typography.xs.size)
                    .child("默认模板"),
            );
        }
        if self.comm_current.is_none() {
            info = info.child(
                div()
                    .text_size(theme.typography.xs.size)
                    .text_color(theme.colors.warning)
                    .child("尚未选择模板，请在右上角「更多」中新建加载器配置模板"),
            );
        }
        content = content.child(info);

        content.into_any_element()
    }

    pub fn save_communicator_template(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.read_comm_form(cx);
        let Some(name) = self.comm_current.clone() else {
            self.toast("提示", "请先创建加载器配置模板", cx);
            return;
        };
        if let Err(message) = self.comm_form.validate() {
            self.toast("保存失败", message, cx);
            return;
        }
        let form = self.comm_form.clone();
        if let Err(err) = save_json(&self.paths.communicator_file(&name), &form) {
            self.error_toast("保存失败", &err, cx);
            return;
        }
        self.comm_saved = form;
        self.log(format!("[{}]已保存加载器配置[{name}]", now_str()));
        self.toast("保存配置成功", format!("加载器配置[{name}]已保存"), cx);
    }

    pub fn load_model_action(&mut self, cx: &mut Context<Self>) {
        self.read_comm_form(cx);
        if let Err(message) = self.comm_form.validate() {
            self.toast("提示", message, cx);
            return;
        }
        self.model_status = ModelStatus::Loading;
        self.engine.load_model(self.comm_form.clone());
        cx.notify();
    }

    pub fn set_default_communicator(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.read_comm_form(cx);
        let Some(name) = self.comm_current.clone() else {
            self.toast("提示", "请先选择加载器配置模板", cx);
            return;
        };
        let saved = load_json::<CommunicatorConfig>(&self.paths.communicator_file(&name)).ok();
        if saved.as_ref() != Some(&self.comm_form) {
            self.toast(
                "提示",
                "检测到当前加载器配置模板被修改，请先保存",
                cx,
            );
            return;
        }
        self.config.default_communicator = Some(name.clone());
        self.save_app_config();
        self.toast(
            "设置成功",
            format!("设置[{name}]为默认加载器模板成功"),
            cx,
        );
    }

    pub fn open_comm_name_dialog(
        &mut self,
        mode: CommNameMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let default_value = match &mode {
            CommNameMode::New => String::new(),
            CommNameMode::Rename(old) => old.clone(),
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("请输入加载器配置的名称")
                .default_value(default_value)
        });
        self.dialog = Some(DialogState::CommName {
            mode,
            input,
            error: None,
        });
        cx.notify();
    }

    pub fn open_comm_rename_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.comm_current.clone() else {
            self.toast("提示", "请先选择加载器配置模板", cx);
            return;
        };
        self.open_comm_name_dialog(CommNameMode::Rename(name), window, cx);
    }

    pub fn open_comm_delete_dialog(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.comm_current.clone() else {
            self.toast("提示", "请先选择加载器配置模板", cx);
            return;
        };
        self.dialog = Some(DialogState::CommDelete { name });
        cx.notify();
    }

    pub fn confirm_comm_name(
        &mut self,
        mode: CommNameMode,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = input.read(cx).value().trim().to_string();
        if name.is_empty() {
            if let Some(DialogState::CommName { error, .. }) = &mut self.dialog {
                *error = Some("名称不能为空".to_string());
            }
            cx.notify();
            return;
        }
        if name.chars().any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
            if let Some(DialogState::CommName { error, .. }) = &mut self.dialog {
                *error = Some("名称不能包含 \\ / : * ? \" < > | 等字符".to_string());
            }
            cx.notify();
            return;
        }
        match mode {
            CommNameMode::New => {
                let path = self.paths.communicator_file(&name);
                if path.exists() {
                    if let Some(DialogState::CommName { error, .. }) = &mut self.dialog {
                        *error = Some("已存在同名配置模板，请更换名称".to_string());
                    }
                    cx.notify();
                    return;
                }
                let cfg = CommunicatorConfig::new_template();
                if let Err(err) = save_json(&path, &cfg) {
                    self.error_toast("创建失败", &err, cx);
                    return;
                }
                self.comm_current = Some(name.clone());
                self.comm_form = cfg.clone();
                self.comm_saved = cfg;
                self.refresh_communicators(window, cx);
                self.sync_comm_inputs(window, cx);
            }
            CommNameMode::Rename(old) => {
                if name == old {
                    self.dialog = None;
                    cx.notify();
                    return;
                }
                let target = self.paths.communicator_file(&name);
                if target.exists() {
                    if let Some(DialogState::CommName { error, .. }) = &mut self.dialog {
                        *error = Some("已存在同名配置模板，请更换名称".to_string());
                    }
                    cx.notify();
                    return;
                }
                let source = self.paths.communicator_file(&old);
                if let Err(err) = fs::rename(&source, &target) {
                    self.error_toast(
                        "重命名失败",
                        &AppError::file_save(format!("重命名配置失败: {err}")),
                        cx,
                    );
                    return;
                }
                let was_default = self.config.default_communicator.as_deref() == Some(old.as_str());
                if was_default {
                    self.config.default_communicator = Some(name.clone());
                    self.save_app_config();
                }
                self.comm_current = Some(name.clone());
                self.refresh_communicators(window, cx);
            }
        }
        self.dialog = None;
        cx.notify();
    }

    pub fn confirm_comm_delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.paths.communicator_file(name);
        if path.exists() {
            if let Err(err) = fs::remove_file(&path) {
                self.error_toast(
                    "删除失败",
                    &AppError::file_save(format!("删除配置失败: {err}")),
                    cx,
                );
                return;
            }
        }
        if self.config.default_communicator.as_deref() == Some(name) {
            self.config.default_communicator = None;
            self.save_app_config();
        }
        self.refresh_communicators(window, cx);
        let next = self.comm_templates.first().cloned();
        self.comm_current = next.clone();
        if let Some(next_name) = next {
            if let Ok(cfg) = load_json::<CommunicatorConfig>(&self.paths.communicator_file(&next_name)) {
                self.comm_form = cfg.clone();
                self.comm_saved = cfg;
            }
        } else {
            self.comm_form = CommunicatorConfig::default();
            self.comm_saved = self.comm_form.clone();
        }
        self.sync_comm_inputs(window, cx);
        self.dialog = None;
        cx.notify();
    }
}
