use super::*;

impl AppRoot {
    pub(super) fn render_templates(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> impl IntoElement {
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

        let select_row = |label: &'static str, select: &Entity<SelectState>, hint: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(theme.space(4.))
                .child(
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
                        ),
                )
                .child(div().flex_1().min_w_0().child(Select::new(select).placeholder("请选择").w_full()))
        };

        let basic = card(
            "基础配置",
            "上下文记忆会把之前的翻译结果一并发送给模型，提升译文一致性，但会消耗更多时间与上下文长度。",
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(theme.space(4.))
                .child(
                    div()
                        .w(theme.space(36.))
                        .flex_shrink_0()
                        .text_color(theme.colors.muted_foreground)
                        .child("上下文记忆条数"),
                )
                .child(div().w(theme.space(28.)).child(Input::new(&self.template_history_input)))
                .child(
                    div()
                        .text_size(theme.typography.xs.size)
                        .text_color(theme.colors.muted_foreground)
                        .child("范围 0 - 50"),
                ),
        );

        let rules = card(
            "规则模板",
            "翻译任务会按所选模板执行。名词替换与清理规则在首次翻译时生效，结果校验对之后的每次翻译生效。",
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(theme.space(4.))
                .child(
                    div()
                        .w(theme.space(36.))
                        .flex_shrink_0()
                        .text_color(theme.colors.muted_foreground)
                        .child("模板文件夹"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Select::new(&self.template_dic_select).placeholder("请选择").w_full()),
                ),
        )
        .child(select_row(
            "提示词",
            &self.template_prompt_select,
            "用于生成与模型的对话示例",
        ))
        .child(select_row(
            "名词替换",
            &self.template_replace_select,
            "翻译前将指定名词替换为目标文本",
        ))
        .child(select_row(
            "清理规则",
            &self.template_clean_select,
            "校验哪些句子需要被保留并送去翻译",
        ))
        .child(select_row(
            "结果校验",
            &self.template_verify_select,
            "校验模型返回的译文是否合格",
        ));

        let mut params = card(
            "生成参数",
            "合并翻译、逐句翻译与重试翻译使用不同的采样参数，点击编辑可调整 MaxTokens、Temperature、终结符等。",
        );
        for (target, title) in [
            (ParamTarget::Mult, "合并翻译"),
            (ParamTarget::Single, "逐句翻译"),
            (ParamTarget::Retry, "重试翻译"),
        ] {
            let p = match target {
                ParamTarget::Mult => &self.template_form.params_mult,
                ParamTarget::Single => &self.template_form.params_single,
                ParamTarget::Retry => &self.template_form.params_retry,
            };
            params = params.child(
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
                            .child(div().font_weight(FontWeight::MEDIUM).child(title))
                            .child(
                                div()
                                    .text_size(theme.typography.xs.size)
                                    .text_color(theme.colors.muted_foreground)
                                    .child(format!(
                                        "MaxTokens {} · Temperature {} · TopP {} · 终结符 {} 个",
                                        p.max_tokens,
                                        p.temperature,
                                        p.top_p,
                                        p.stops.len()
                                    )),
                            ),
                    )
                    .child(
                        btn(format!("template.edit.{title}"))
                            .variant(ButtonVariant::Outline)
                            .size(ButtonSize::Sm)
                            .label("编辑")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_param_edit_dialog(target, window, cx);
                            })),
                    ),
            );
        }

        let has_config = !self.template_configs.is_empty();
        let mut root = div()
            .id("templates.scroll")
            .size_full()
            .overflow_y_scroll()
            .p(theme.space(4.))
            .flex()
            .flex_col()
            .gap(theme.space(4.));

        if !has_config {
            root = root.child(
                div()
                    .px(theme.space(4.))
                    .py(theme.space(3.))
                    .rounded(theme.radius.md)
                    .bg(theme.colors.warning.opacity(0.12))
                    .text_color(theme.colors.warning)
                    .child("未找到翻译模板配置文件，请检查数据目录下的「模板」文件夹。"),
            );
        }

        root.child(basic).child(rules).child(params).into_any_element()
    }
}
