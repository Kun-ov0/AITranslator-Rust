use super::*;

impl AppRoot {
    pub(super) fn render_manual(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> impl IntoElement {
        let local_not_loaded = self.comm_form.communicator_type == CommunicatorType::Llama
            && !self.engine.is_model_loaded();
        let task_running = self.active_task.is_some();

        let mut top = div()
            .flex()
            .items_center()
            .gap(theme.space(3.))
            .flex_wrap()
            .child(
                div()
                    .text_color(theme.colors.muted_foreground)
                    .child("目标语言"),
            );
        for lang in [
            TargetLanguage::Chinese,
            TargetLanguage::English,
            TargetLanguage::Japanese,
        ] {
            let selected = self.manual_language == lang;
            top = top.child(
                btn(format!("manual.lang.{}", lang.label()))
                    .variant(if selected {
                        ButtonVariant::Default
                    } else {
                        ButtonVariant::Outline
                    })
                    .size(ButtonSize::Sm)
                    .label(lang.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_manual_language(lang, cx);
                    })),
            );
        }
        top = top.child(div().flex_1()).child(
            btn("manual.params")
                .variant(ButtonVariant::Outline)
                .size(ButtonSize::Sm)
                .label("提示词与参数")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_manual_params_dialog(window, cx);
                })),
        );

        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .gap(theme.space(3.))
            .p(theme.space(4.))
            .min_h_0()
            .child(top);

        if task_running {
            root = root.child(
                div()
                    .px(theme.space(3.))
                    .py(theme.space(2.))
                    .rounded(theme.radius.md)
                    .bg(theme.colors.warning.opacity(0.12))
                    .text_color(theme.colors.warning)
                    .child("手动翻译会和翻译任务抢占翻译资源，请先暂停翻译任务"),
            );
        }
        if local_not_loaded {
            root = root.child(
                div()
                    .px(theme.space(3.))
                    .py(theme.space(2.))
                    .rounded(theme.radius.md)
                    .bg(theme.colors.destructive.opacity(0.12))
                    .text_color(theme.colors.destructive)
                    .child("请先加载模型！"),
            );
        }

        // 原文输入
        let input_area = div()
            .id("manual.input.wrap")
            .key_context("ManualInput")
            .on_action(cx.listener(|this, _: &ManualTranslate, window, cx| {
                this.run_manual_translate(window, cx);
            }))
            .flex_1()
            .min_h(theme.space(28.))
            .min_w_0()
            .overflow_hidden()
            .rounded(theme.radius.lg)
            .border_1()
            .border_color(theme.colors.input)
            .bg(theme.colors.background)
            .child(
                Textarea::new(&self.manual_input)
                    .aria_label("待翻译文本")
                    .w_full()
                    .h_full(),
            );

        let mut actions = div()
            .flex()
            .items_center()
            .gap(theme.space(2.))
            .child(
                btn("manual.translate")
                    .label(if self.manual_translating { "翻译中…" } else { "翻译" })
                    .disabled(self.manual_translating || task_running)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_manual_translate(window, cx);
                    })),
            )
            .child(
                btn("manual.retry")
                    .variant(ButtonVariant::Outline)
                    .label("重试")
                    .disabled(self.manual_translating || task_running)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_manual_translate(window, cx);
                    })),
            )
            .child(
                btn("manual.copy")
                    .variant(ButtonVariant::Outline)
                    .label("复制译文")
                    .disabled(self.manual_result.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.manual_result.is_empty() {
                            return;
                        }
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            this.manual_result.clone(),
                        ));
                        this.manual_copied = Some(Instant::now());
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(theme.typography.xs.size)
                    .text_color(theme.colors.muted_foreground)
                    .child("快捷键：Ctrl + Enter"),
            );
        if let Some(at) = self.manual_copied {
            if at.elapsed() < Duration::from_secs(3) {
                actions = actions.child(
                    div()
                        .text_size(theme.typography.xs.size)
                        .text_color(theme.colors.success)
                        .child("已复制到剪贴板"),
                );
            }
        }

        // 译文输出
        let output_body = if let Some(err) = &self.manual_error {
            div()
                .text_color(theme.colors.destructive)
                .child(err.clone())
                .into_any_element()
        } else if self.manual_translating {
            div()
                .text_color(theme.colors.muted_foreground)
                .child("翻译中…")
                .into_any_element()
        } else if self.manual_result.is_empty() {
            div()
                .text_color(theme.colors.muted_foreground)
                .child("翻译结果会显示在这里")
                .into_any_element()
        } else {
            div()
                .child(self.manual_result.clone())
                .into_any_element()
        };

        let output_area = div()
            .flex_1()
            .min_h(theme.space(24.))
            .min_w_0()
            .rounded(theme.radius.lg)
            .border_1()
            .border_color(theme.colors.border)
            .bg(theme.colors.card)
            .text_color(theme.colors.card_foreground)
            .child(
                div()
                    .id("manual.output")
                    .size_full()
                    .overflow_y_scroll()
                    .p(theme.space(3.))
                    .child(output_body),
            );

        root.child(
            div()
                .text_size(theme.typography.sm.size)
                .font_weight(FontWeight::MEDIUM)
                .child("原文"),
        )
        .child(input_area)
        .child(actions)
        .child(
            div()
                .text_size(theme.typography.sm.size)
                .font_weight(FontWeight::MEDIUM)
                .child("译文"),
        )
        .child(output_area)
        .into_any_element()
    }
}
