use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamTarget {
    Mult,
    Single,
    Retry,
}

impl ParamTarget {
    pub fn title(self) -> &'static str {
        match self {
            Self::Mult => "合并翻译参数",
            Self::Single => "逐句翻译参数",
            Self::Retry => "重试翻译参数",
        }
    }
}

#[derive(Clone, Debug)]
pub enum CommNameMode {
    New,
    Rename(String),
}

pub struct ReplaceRow {
    pub key: Entity<InputState>,
    pub value: Entity<InputState>,
}

impl ReplaceRow {
    pub fn new(window: &mut Window, cx: &mut Context<AppRoot>, key: &str, value: &str) -> Self {
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("被替换词")
                .default_value(key.to_string())
        });
        let value = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("替换为")
                .default_value(value.to_string())
        });
        Self { key, value }
    }
}

pub struct ParamFields {
    pub max_tokens: Entity<InputState>,
    pub temperature: Entity<InputState>,
    pub frequency_penalty: Entity<InputState>,
    pub presence_penalty: Entity<InputState>,
    pub top_p: Entity<InputState>,
    pub stops: Entity<TextareaState>,
}

impl ParamFields {
    pub fn new(window: &mut Window, cx: &mut Context<AppRoot>, params: &TranslateParams) -> Self {
        let max_tokens = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("1024")
                .default_value(params.max_tokens.to_string())
        });
        let temperature = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("0.6")
                .default_value(format!("{}", params.temperature))
        });
        let frequency_penalty = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("0.0")
                .default_value(format!("{}", params.frequency_penalty))
        });
        let presence_penalty = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("0.0")
                .default_value(format!("{}", params.presence_penalty))
        });
        let top_p = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("0.9")
                .default_value(format!("{}", params.top_p))
        });
        let stops = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("每行一个终结符")
                .default_value(escape_stops(&params.stops))
        });
        Self {
            max_tokens,
            temperature,
            frequency_penalty,
            presence_penalty,
            top_p,
            stops,
        }
    }

    pub fn read(&self, cx: &App) -> Result<TranslateParams, String> {
        let max_tokens = self
            .max_tokens
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .map_err(|_| "MaxTokens 必须是整数".to_string())?;
        let parse_f64 = |value: String, name: &str| -> Result<f64, String> {
            value
                .trim()
                .parse::<f64>()
                .map_err(|_| format!("{name} 必须是数字"))
        };
        let temperature = parse_f64(self.temperature.read(cx).value().to_string(), "Temperature")?;
        let frequency_penalty = parse_f64(
            self.frequency_penalty.read(cx).value().to_string(),
            "Frequency Penalty",
        )?;
        let presence_penalty = parse_f64(
            self.presence_penalty.read(cx).value().to_string(),
            "Presence Penalty",
        )?;
        let top_p = parse_f64(self.top_p.read(cx).value().to_string(), "Top P")?;
        let stops = unescape_stops(&self.stops.read(cx).value());
        let mut params = TranslateParams {
            max_tokens,
            temperature,
            frequency_penalty,
            presence_penalty,
            top_p,
            stops,
        };
        params.clamp();
        Ok(params)
    }
}

pub enum DialogState {
    Statement,
    ConfirmRemove {
        dic: String,
        file_name: String,
        checked: bool,
    },
    ConfirmRemoveAll {
        checked: bool,
    },
    ConfirmMergeFailed {
        dic: String,
        file_name: String,
    },
    TaskConfig {
        dic: String,
        template_select: Entity<SelectState>,
        replaces: Vec<ReplaceRow>,
        error: Option<String>,
    },
    ParamEdit {
        target: ParamTarget,
        fields: ParamFields,
        error: Option<String>,
    },
    ManualParams {
        system: Entity<InputState>,
        user: Entity<InputState>,
        fields: ParamFields,
        error: Option<String>,
    },
    CommName {
        mode: CommNameMode,
        input: Entity<InputState>,
        error: Option<String>,
    },
    CommDelete {
        name: String,
    },
}

impl AppRoot {
    pub fn open_task_config(&mut self, dic: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.find_task(dic) else {
            return;
        };
        let current_template = task.config.template_config.clone();
        let replaces_snapshot: Vec<(String, String)> = task
            .config
            .replaces
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let items: Vec<SelectItem> = self
            .template_configs
            .iter()
            .map(|name| SelectItem::new(name.clone(), name.clone()))
            .collect();
        let value = current_template
            .filter(|v| self.template_configs.iter().any(|n| n == v))
            .map(SharedString::from);
        let template_select = cx.new(|cx| {
            let mut state = SelectState::new(items, window, cx);
            state.set_value(value, window, cx);
            state
        });
        let replaces: Vec<ReplaceRow> = replaces_snapshot
            .iter()
            .map(|(k, v)| ReplaceRow::new(window, cx, k, v))
            .collect();
        self.dialog = Some(DialogState::TaskConfig {
            dic: dic.to_string(),
            template_select,
            replaces,
            error: None,
        });
        cx.notify();
    }

    pub fn open_param_edit_dialog(
        &mut self,
        target: ParamTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let params = match target {
            ParamTarget::Mult => self.template_form.params_mult.clone(),
            ParamTarget::Single => self.template_form.params_single.clone(),
            ParamTarget::Retry => self.template_form.params_retry.clone(),
        };
        let fields = ParamFields::new(window, cx, &params);
        self.dialog = Some(DialogState::ParamEdit {
            target,
            fields,
            error: None,
        });
        cx.notify();
    }

    pub fn open_manual_params_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let system_value = self.manual_system_prompt.clone();
        let user_value = self.manual_user_prompt.clone();
        let system = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("人设")
                .default_value(system_value)
        });
        let user = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("提示词")
                .default_value(user_value)
        });
        let params = self.manual_params.clone();
        let fields = ParamFields::new(window, cx, &params);
        self.dialog = Some(DialogState::ManualParams {
            system,
            user,
            fields,
            error: None,
        });
        cx.notify();
    }

    fn confirm_param_edit(
        &mut self,
        target: ParamTarget,
        fields: ParamFields,
        cx: &mut Context<Self>,
    ) {
        match fields.read(cx) {
            Ok(params) => {
                match target {
                    ParamTarget::Mult => self.template_form.params_mult = params,
                    ParamTarget::Single => self.template_form.params_single = params,
                    ParamTarget::Retry => self.template_form.params_retry = params,
                }
                self.dialog = None;
            }
            Err(message) => {
                self.dialog = Some(DialogState::ParamEdit {
                    target,
                    fields,
                    error: Some(message),
                });
            }
        }
        cx.notify();
    }

    fn confirm_manual_params(
        &mut self,
        system: Entity<InputState>,
        user: Entity<InputState>,
        fields: ParamFields,
        cx: &mut Context<Self>,
    ) {
        match fields.read(cx) {
            Ok(params) => {
                self.manual_system_prompt = system.read(cx).value().to_string();
                self.manual_user_prompt = user.read(cx).value().to_string();
                self.manual_params = params;
                self.dialog = None;
            }
            Err(message) => {
                self.dialog = Some(DialogState::ManualParams {
                    system,
                    user,
                    fields,
                    error: Some(message),
                });
            }
        }
        cx.notify();
    }

    fn confirm_task_config(
        &mut self,
        dic: &str,
        template_select: Entity<SelectState>,
        replaces: Vec<ReplaceRow>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let template = template_select.read(cx).value().map(|s| s.to_string());
        if template.is_none() {
            self.dialog = Some(DialogState::TaskConfig {
                dic: dic.to_string(),
                template_select,
                replaces,
                error: Some("必须选择翻译模板".to_string()),
            });
            cx.notify();
            return;
        }
        let mut map = indexmap::IndexMap::new();
        let mut error: Option<String> = None;
        for row in &replaces {
            let key = row.key.read(cx).value().to_string();
            let value = row.value.read(cx).value().to_string();
            if key.trim().is_empty() {
                error = Some("存在空被替换字".to_string());
                break;
            }
            if map.contains_key(&key) {
                error = Some("存在重复的被替换字".to_string());
                break;
            }
            map.insert(key, value);
        }
        if let Some(error) = error {
            self.dialog = Some(DialogState::TaskConfig {
                dic: dic.to_string(),
                template_select,
                replaces,
                error: Some(error),
            });
            cx.notify();
            return;
        }
        if let Some(task) = self.find_task_mut(dic) {
            task.config.template_config = template;
            task.config.replaces = map;
        }
        self.save_task_config(dic);
        self.rebuild_task_menu(dic, cx);
        self.dialog = None;
        cx.notify();
    }

    fn add_replace_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(DialogState::TaskConfig { replaces, .. }) = &mut self.dialog {
            replaces.push(ReplaceRow::new(window, cx, "", ""));
            cx.notify();
        }
    }

    fn remove_replace_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(DialogState::TaskConfig { replaces, .. }) = &mut self.dialog {
            if index < replaces.len() {
                replaces.remove(index);
                cx.notify();
            }
        }
    }

    fn move_replace_row(&mut self, index: usize, delta: isize, cx: &mut Context<Self>) {
        if let Some(DialogState::TaskConfig { replaces, .. }) = &mut self.dialog {
            let len = replaces.len();
            if len < 2 {
                return;
            }
            let target = index as isize + delta;
            if target < 0 || target >= len as isize {
                return;
            }
            replaces.swap(index, target as usize);
            cx.notify();
        }
    }

    fn import_replaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("请选择要加载的替换字典")
            .add_filter("Json 文件 (*.json)", &["json"])
            .pick_file()
        else {
            return;
        };
        match load_json::<indexmap::IndexMap<String, String>>(&path) {
            Ok(map) => {
                let rows: Vec<ReplaceRow> = map
                    .iter()
                    .map(|(k, v)| ReplaceRow::new(window, cx, k, v))
                    .collect();
                if let Some(DialogState::TaskConfig { replaces, error, .. }) = &mut self.dialog {
                    *replaces = rows;
                    *error = None;
                }
                self.toast("导入成功", format!("已导入 {} 条替换词", map.len()), cx);
            }
            Err(err) => self.error_toast("导入失败", &err, cx),
        }
    }

    fn export_replaces(&mut self, cx: &mut Context<Self>) {
        let Some(DialogState::TaskConfig { replaces, .. }) = &self.dialog else {
            return;
        };
        let mut map = indexmap::IndexMap::new();
        for row in replaces {
            let key = row.key.read(cx).value().to_string();
            let value = row.value.read(cx).value().to_string();
            if !key.trim().is_empty() {
                map.insert(key, value);
            }
        }
        if map.is_empty() {
            self.toast("提示", "当前替换列表数量为0，无法导出", cx);
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .set_title("请选择替换字典的保存位置")
            .set_file_name("Replace.json")
            .add_filter("Json 文件 (*.json)", &["json"])
            .save_file()
        else {
            return;
        };
        match save_json(&path, &map) {
            Ok(()) => self.toast("导出成功", format!("已导出 {} 条替换词", map.len()), cx),
            Err(err) => self.error_toast("导出失败", &err, cx),
        }
    }

    pub(super) fn render_dialog(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> Option<gpui_kit::AnyElement> {
        let dialog = self.dialog.as_ref()?;

        let card_base = |width_units: f32| {
            div()
                .w(theme.space(width_units))
                .max_w_full()
                .max_h(theme.space(165.))
                .flex()
                .flex_col()
                .gap(theme.space(4.))
                .p(theme.space(6.))
                .bg(theme.colors.popover)
                .text_color(theme.colors.popover_foreground)
                .border_1()
                .border_color(theme.colors.border)
                .rounded(theme.radius.xl)
        };

        let title = |text: &'static str| {
            div()
                .font_family(theme.fonts.heading.clone())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(theme.typography.lg.size)
                .line_height(theme.typography.lg.line_height)
                .child(text)
        };

        let footer = |left: gpui_kit::AnyElement, right: gpui_kit::AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(theme.space(2.))
                .child(left)
                .child(right)
        };

        let card = match dialog {
            DialogState::Statement => {
                let lines = [
                    "AITranslator 皆仅供学习交流使用，开发者对使用本软件造成的问题不负任何责任。",
                    "使用此软件翻译时，请遵守所使用模型或平台的相关规定。",
                    "所有使用本软件翻译的文件与其衍生成果均禁止任何形式的商用！",
                    "所有使用本软件翻译的文件与其衍生成果均与软件制作者无关，请各位遵守法律，合法翻译。",
                    "本软件为免费使用，如果您是付费购买的，请立刻举报您购买的平台。",
                ];
                let mut body = div()
                    .id("dialog.statement.body")
                    .flex()
                    .flex_col()
                    .gap(theme.space(3.))
                    .overflow_y_scroll()
                    .pr(theme.space(2.));
                for line in lines {
                    body = body.child(div().text_color(theme.colors.muted_foreground).child(line));
                }
                card_base(150.)
                    .child(title("软件声明"))
                    .child(body)
                    .child(footer(
                        btn("statement.reject")
                            .variant(ButtonVariant::Outline)
                            .label("拒绝")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dialog = None;
                                cx.quit();
                            }))
                            .into_any_element(),
                        btn("statement.agree")
                            .label("同意")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.config.agreed_statement = true;
                                this.save_app_config();
                                this.dialog = None;
                                cx.notify();
                            }))
                            .into_any_element(),
                    ))
            }
            DialogState::ConfirmRemove {
                dic,
                file_name,
                checked,
            } => {
                let dic_confirm = dic.clone();
                card_base(120.)
                    .child(title("确认删除"))
                    .child(
                        div()
                            .text_color(theme.colors.muted_foreground)
                            .child(format!(
                                "任务[{file_name}]的翻译进度与数据将被清除，且不可恢复。如您确认，请打开下方的确认开关。"
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme.space(4.))
                            .child("确认清除")
                            .child(
                                Switch::new("confirm.remove.switch")
                                    .aria_label("确认清除")
                                    .checked(*checked)
                                    .on_change(cx.listener(|this, value, _, cx| {
                                        if let Some(DialogState::ConfirmRemove { checked, .. }) =
                                            &mut this.dialog
                                        {
                                            *checked = *value;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .child(footer(
                        btn("confirm.remove.cancel")
                            .variant(ButtonVariant::Outline)
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dialog = None;
                                cx.notify();
                            }))
                            .into_any_element(),
                        btn("confirm.remove.ok")
                            .variant(ButtonVariant::Destructive)
                            .label("确认")
                            .disabled(!*checked)
                            .on_click(cx.listener({
                                let dic = dic_confirm.clone();
                                move |this, _, _, cx| {
                                    this.dialog = None;
                                    this.confirm_remove_task(&dic, cx);
                                }
                            }))
                            .into_any_element(),
                    ))
            }
            DialogState::ConfirmRemoveAll { checked } => card_base(120.)
                .child(title("清空已完成任务"))
                .child(
                    div()
                        .text_color(theme.colors.muted_foreground)
                        .child("将清除所有已完成任务的数据文件夹，且不可恢复。如您确认，请打开下方的确认开关。"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(theme.space(4.))
                        .child("确认清空")
                        .child(
                            Switch::new("confirm.remove_all.switch")
                                .aria_label("确认清空")
                                .checked(*checked)
                                .on_change(cx.listener(|this, value, _, cx| {
                                    if let Some(DialogState::ConfirmRemoveAll { checked }) =
                                        &mut this.dialog
                                    {
                                        *checked = *value;
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .child(footer(
                    btn("confirm.remove_all.cancel")
                        .variant(ButtonVariant::Outline)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                    btn("confirm.remove_all.ok")
                        .variant(ButtonVariant::Destructive)
                        .label("确认")
                        .disabled(!*checked)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            this.remove_all_completed(cx);
                        }))
                        .into_any_element(),
                )),
            DialogState::ConfirmMergeFailed { dic, file_name } => {
                let dic_cancel = dic.clone();
                let dic_ok = dic.clone();
                card_base(140.)
                    .child(title("存在翻译失败内容"))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme.space(2.))
                            .text_color(theme.colors.muted_foreground)
                            .child(format!(
                                "任务[{file_name}]当前存在翻译失败的内容，请选择后续操作："
                            ))
                            .child("· 继续合并：把「翻译失败」中的内容一并合并到结果中。")
                            .child("· 取消：暂停合并并打开任务文件夹，手动翻译「翻译失败」中的内容。"),
                    )
                    .child(footer(
                        btn("merge.failed.cancel")
                            .variant(ButtonVariant::Outline)
                            .label("取消并打开文件夹")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dialog = None;
                                this.open_task_folder(&dic_cancel, cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                        btn("merge.failed.ok")
                            .label("继续合并")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dialog = None;
                                this.do_merge_task(&dic_ok, cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                    ))
            }
            DialogState::TaskConfig {
                dic,
                template_select,
                replaces,
                error,
            } => {
                let mut body = div()
                    .id("dialog.taskconfig.body")
                    .flex()
                    .flex_col()
                    .gap(theme.space(3.))
                    .min_h_0()
                    .overflow_y_scroll()
                    .pr(theme.space(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.space(4.))
                            .child(
                                div()
                                    .w(theme.space(28.))
                                    .flex_shrink_0()
                                    .text_color(theme.colors.muted_foreground)
                                    .child("翻译模板"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Select::new(template_select).placeholder("请选择翻译模板").w_full()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme.space(3.))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("文本替换"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(theme.space(2.))
                                    .child(
                                        btn("replace.add")
                                            .variant(ButtonVariant::Outline)
                                            .size(ButtonSize::Sm)
                                            .label("添加")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.add_replace_row(window, cx);
                                            })),
                                    )
                                    .child(
                                        btn("replace.import")
                                            .variant(ButtonVariant::Outline)
                                            .size(ButtonSize::Sm)
                                            .label("导入")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.import_replaces(window, cx);
                                            })),
                                    )
                                    .child(
                                        btn("replace.export")
                                            .variant(ButtonVariant::Outline)
                                            .size(ButtonSize::Sm)
                                            .label("导出")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.export_replaces(cx);
                                            })),
                                    ),
                            ),
                    );

                if replaces.is_empty() {
                    body = body.child(
                        div()
                            .text_size(theme.typography.xs.size)
                            .text_color(theme.colors.muted_foreground)
                            .child("暂无额外替换词，点击「添加」或「导入」创建。"),
                    );
                }
                for (index, row) in replaces.iter().enumerate() {
                    let up_disabled = index == 0;
                    let down_disabled = index + 1 == replaces.len();
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.space(2.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&row.key).aria_label("被替换词")),
                            )
                            .child(
                                div()
                                    .text_color(theme.colors.muted_foreground)
                                    .child("→"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&row.value).aria_label("替换为")),
                            )
                            .child(with_tooltip(
                                ("replace.up.tip", index),
                                "上移",
                                btn(("replace.up", index))
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::IconSm)
                                    .aria_label("上移")
                                    .disabled(up_disabled)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_replace_row(index, -1, cx);
                                    }))
                                    .child(icon(LucideIcon::ArrowUp, 3.5, theme.colors.foreground, theme)),
                            ))
                            .child(with_tooltip(
                                ("replace.down.tip", index),
                                "下移",
                                btn(("replace.down", index))
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::IconSm)
                                    .aria_label("下移")
                                    .disabled(down_disabled)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_replace_row(index, 1, cx);
                                    }))
                                    .child(icon(LucideIcon::ArrowDown, 3.5, theme.colors.foreground, theme)),
                            ))
                            .child(with_tooltip(
                                ("replace.remove.tip", index),
                                "删除",
                                btn(("replace.remove", index))
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::IconSm)
                                    .aria_label("删除")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_replace_row(index, cx);
                                    }))
                                    .child(icon(LucideIcon::X, 3.5, theme.colors.destructive, theme)),
                            )),
                    );
                }

                let mut card = card_base(190.)
                    .child(title("翻译参数"))
                    .child(
                        div()
                            .text_size(theme.typography.xs.size)
                            .text_color(theme.colors.muted_foreground)
                            .child("选择任务使用的翻译模板，并按需添加仅对该任务生效的文本替换词。"),
                    )
                    .child(body);
                if let Some(error) = error {
                    card = card.child(
                        div()
                            .text_size(theme.typography.xs.size)
                            .text_color(theme.colors.destructive)
                            .child(error.clone()),
                    );
                }
                let dic_ok = dic.clone();
                card.child(footer(
                    btn("taskconfig.cancel")
                        .variant(ButtonVariant::Outline)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                    btn("taskconfig.ok")
                        .label("确认")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(DialogState::TaskConfig {
                                template_select,
                                replaces,
                                ..
                            }) = this.dialog.take()
                            {
                                this.confirm_task_config(
                                    &dic_ok,
                                    template_select,
                                    replaces,
                                    window,
                                    cx,
                                );
                            }
                        }))
                        .into_any_element(),
                ))
            }
            DialogState::ParamEdit {
                target,
                fields,
                error,
            } => {
                let target = *target;
                let mut card = card_base(150.)
                    .child(title(target.title()))
                    .child(self.render_param_fields(fields, theme, cx));
                if let Some(error) = error {
                    card = card.child(
                        div()
                            .text_size(theme.typography.xs.size)
                            .text_color(theme.colors.destructive)
                            .child(error.clone()),
                    );
                }
                card.child(footer(
                    btn("param.cancel")
                        .variant(ButtonVariant::Outline)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                    btn("param.ok")
                        .label("确认")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(DialogState::ParamEdit { fields, .. }) = this.dialog.take() {
                                this.confirm_param_edit(target, fields, cx);
                            }
                        }))
                        .into_any_element(),
                ))
            }
            DialogState::ManualParams {
                system,
                user,
                fields,
                error,
            } => {
                let mut card = card_base(160.)
                    .child(title("手动翻译提示词与参数"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.space(4.))
                            .child(
                                div()
                                    .w(theme.space(28.))
                                    .flex_shrink_0()
                                    .text_color(theme.colors.muted_foreground)
                                    .child("人设"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(system).aria_label("人设")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.space(4.))
                            .child(
                                div()
                                    .w(theme.space(28.))
                                    .flex_shrink_0()
                                    .text_color(theme.colors.muted_foreground)
                                    .child("提示词"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(user).aria_label("提示词")),
                            ),
                    )
                    .child(
                        div()
                            .id("dialog.manualparams.body")
                            .max_h(theme.space(100.))
                            .overflow_y_scroll()
                            .pr(theme.space(2.))
                            .child(self.render_param_fields(fields, theme, cx)),
                    );
                if let Some(error) = error {
                    card = card.child(
                        div()
                            .text_size(theme.typography.xs.size)
                            .text_color(theme.colors.destructive)
                            .child(error.clone()),
                    );
                }
                card.child(footer(
                    btn("manualparams.cancel")
                        .variant(ButtonVariant::Outline)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                    btn("manualparams.ok")
                        .label("确认")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(DialogState::ManualParams {
                                system,
                                user,
                                fields,
                                ..
                            }) = this.dialog.take()
                            {
                                this.confirm_manual_params(system, user, fields, cx);
                            }
                        }))
                        .into_any_element(),
                ))
            }
            DialogState::CommName { mode, input, error } => {
                let title_text = match mode {
                    CommNameMode::New => "新建加载器配置",
                    CommNameMode::Rename(_) => "重命名加载器配置",
                };
                let mut card = card_base(120.)
                    .child(title(title_text))
                    .child(
                        div()
                            .text_color(theme.colors.muted_foreground)
                            .child("请输入加载器配置的名称"),
                    )
                    .child(Input::new(input).aria_label("加载器配置名称"));
                if let Some(error) = error {
                    card = card.child(
                        div()
                            .text_size(theme.typography.xs.size)
                            .text_color(theme.colors.destructive)
                            .child(error.clone()),
                    );
                }
                let mode_ok = mode.clone();
                let input_ok = input.clone();
                card.child(footer(
                    btn("commname.cancel")
                        .variant(ButtonVariant::Outline)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        }))
                        .into_any_element(),
                    btn("commname.ok")
                        .label("确认")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_comm_name(mode_ok.clone(), &input_ok, window, cx);
                        }))
                        .into_any_element(),
                ))
            }
            DialogState::CommDelete { name } => {
                let name_ok = name.clone();
                card_base(110.)
                    .child(title("删除加载器配置"))
                    .child(
                        div()
                            .text_color(theme.colors.muted_foreground)
                            .child(format!(
                                "配置[{name}]删除后不可恢复，请确认是否要删除。"
                            )),
                    )
                    .child(footer(
                        btn("commdelete.cancel")
                            .variant(ButtonVariant::Outline)
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dialog = None;
                                cx.notify();
                            }))
                            .into_any_element(),
                        btn("commdelete.ok")
                            .variant(ButtonVariant::Destructive)
                            .label("删除")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.confirm_comm_delete(&name_ok, window, cx);
                            }))
                            .into_any_element(),
                    ))
            }
        };

        Some(
            div()
                .absolute()
                .inset_0()
                .bg(theme.colors.overlay)
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p(theme.space(6.))
                .child(card)
                .into_any_element(),
        )
    }
}

impl AppRoot {

    fn render_param_fields(
        &self,
        fields: &ParamFields,
        theme: &UiTheme,
        _cx: &mut Context<Self>,
    ) -> Div {
        let row = |label: &'static str, input: Entity<InputState>| {
            div()
                .flex()
                .items_center()
                .gap(theme.space(4.))
                .child(
                    div()
                        .w(theme.space(36.))
                        .flex_shrink_0()
                        .text_color(theme.colors.muted_foreground)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(Input::new(&input)))
        };
        div()
            .flex()
            .flex_col()
            .gap(theme.space(3.))
            .child(row("MaxTokens", fields.max_tokens.clone()))
            .child(row("Temperature", fields.temperature.clone()))
            .child(row("Frequency Penalty", fields.frequency_penalty.clone()))
            .child(row("Presence Penalty", fields.presence_penalty.clone()))
            .child(row("Top P", fields.top_p.clone()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_color(theme.colors.muted_foreground)
                                    .child("终结符"),
                            )
                            .child(
                                div()
                                    .text_size(theme.typography.xs.size)
                                    .text_color(theme.colors.muted_foreground)
                                    .child("每行一个，支持 \\n、\\t 等转义"),
                            ),
                    )
                    .child(
                        div()
                            .h(theme.space(26.))
                            .rounded(theme.radius.md)
                            .border_1()
                            .border_color(theme.colors.input)
                            .child(
                                Textarea::new(&fields.stops)
                                    .aria_label("终结符")
                                    .w_full()
                                    .h_full(),
                            ),
                    ),
            )
    }
}
