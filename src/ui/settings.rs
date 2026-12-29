use super::*;

impl AppRoot {
    pub(super) fn render_settings(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> impl IntoElement {
        let card = |title: &'static str, desc: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(theme.space(2.5))
                .p(theme.space(3.))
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

        // 窄版布局：标签在上、控件占满整行
        let select_row = |label: &'static str, select: &Entity<SelectState>| {
            div()
                .flex()
                .flex_col()
                .gap(theme.space(1.5))
                .child(div().text_color(theme.colors.muted_foreground).child(label))
                .child(Select::new(select).placeholder("请选择").w_full())
        };

        let number_row = |label: &'static str,
                          input: &Entity<InputState>,
                          hint: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(theme.space(1.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(theme.space(3.))
                        .child(div().text_color(theme.colors.muted_foreground).child(label))
                        .child(div().w(theme.space(24.)).child(Input::new(input))),
                )
                .child(
                    div()
                        .text_size(theme.typography.xs.size)
                        .text_color(theme.colors.muted_foreground)
                        .child(hint),
                )
        };

        let defaults = card(
            "默认模板",
            "新建对应类型的任务时会使用所选的翻译模板，可在「翻译模板」页中调整模板内容。",
        )
        .child(select_row("MTool (json 文件)", &self.settings_select_mtool))
        .child(select_row("T++ (csv 文件夹)", &self.settings_select_tpp))
        .child(select_row("字幕 (srt 文件)", &self.settings_select_srt))
        .child(select_row("文本 (txt 文件)", &self.settings_select_txt));

        let options = card(
            "翻译选项",
            "这些选项在任务启动时生效，修改后请点击右上角「应用」保存。",
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.space(3.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme.space(1.))
                        .min_w_0()
                        .flex_1()
                        .child("关闭大模型思考模式")
                        .child(
                            div()
                                .text_size(theme.typography.xs.size)
                                .text_color(theme.colors.muted_foreground)
                                .child("按模型与接口自动选择关闭思考参数（Qwen、GLM、DeepSeek、Kimi、本地自建等）；服务端不支持时自动移除降级，并剥离译文中的 <think> 块"),
                        ),
                )
                .child(
                    Switch::new("settings.disable_thinking")
                        .aria_label("关闭大模型思考模式")
                        .checked(self.settings_form.disable_thinking)
                        .on_change(cx.listener(|this, checked, _, cx| {
                            this.settings_form.disable_thinking = *checked;
                            cx.notify();
                        })),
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
                        .flex()
                        .flex_col()
                        .gap(theme.space(1.))
                        .min_w_0()
                        .flex_1()
                        .child("自动重翻失败部分")
                        .child(
                            div()
                                .text_size(theme.typography.xs.size)
                                .text_color(theme.colors.muted_foreground)
                                .child("任务完成时若存在翻译失败内容，不等待合并，而是自动重新翻译失败部分"),
                        ),
                )
                .child(
                    Switch::new("settings.retry_failed")
                        .aria_label("自动重翻失败部分")
                        .checked(self.settings_form.translate_failed_again)
                        .on_change(cx.listener(|this, checked, _, cx| {
                            this.settings_form.translate_failed_again = *checked;
                            cx.notify();
                        })),
                ),
        )
        .child(number_row(
            "重翻次数",
            &self.settings_failed_times,
            "范围 0 - 20",
        ))
        .child(number_row(
            "并发数",
            &self.settings_workers,
            "范围 1 - 64；OpenAI 兼容接口建议 4，本地模型建议 1",
        ))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.space(3.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme.space(1.))
                        .min_w_0()
                        .flex_1()
                        .child("全部翻译完成自动关闭电脑")
                        .child(
                            div()
                                .text_size(theme.typography.xs.size)
                                .text_color(theme.colors.muted_foreground)
                                .child("仅此次运行生效；全部任务结束且不是手动暂停时执行关机"),
                        ),
                )
                .child(
                    Switch::new("settings.auto_shutdown")
                        .aria_label("全部翻译完成自动关闭电脑")
                        .checked(self.settings_form.auto_shutdown)
                        .on_change(cx.listener(|this, checked, _, cx| {
                            this.settings_form.auto_shutdown = *checked;
                            cx.notify();
                        })),
                ),
        );

        div()
            .id("settings.scroll")
            .size_full()
            .overflow_y_scroll()
            .p(theme.space(3.))
            .flex()
            .flex_col()
            .gap(theme.space(3.))
            .child(defaults)
            .child(options)
            .into_any_element()
    }
}
