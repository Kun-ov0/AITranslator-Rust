use super::*;

use gpuicn::badge::{Badge, BadgeVariant};

impl AppRoot {
    pub(super) fn render_completed(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> impl IntoElement {
        if self.completed.is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(theme.space(6.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(theme.space(3.))
                        .child(icon(
                            LucideIcon::CircleCheck,
                            8.,
                            theme.colors.muted_foreground,
                            theme,
                        ))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("暂无已完成任务"),
                        )
                        .child(
                            div()
                                .text_color(theme.colors.muted_foreground)
                                .child("翻译并合并完成的任务会出现在这里"),
                        ),
                )
                .into_any_element();
        }

        let mut list = div()
            .id("completed.list")
            .size_full()
            .overflow_y_scroll()
            .p(theme.space(3.))
            .flex()
            .flex_col()
            .gap(theme.space(2.5));

        for task in &self.completed {
            let dic = task.dic_name.clone();
            let type_icon = match task.config.translate_type {
                TranslateType::Kv => LucideIcon::FileCode,
                TranslateType::Tpp => LucideIcon::Layers,
                TranslateType::Srt => LucideIcon::Captions,
                TranslateType::Txt => LucideIcon::FileText,
                TranslateType::Unknow => LucideIcon::File,
            };
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.space(2.))
                    .p(theme.space(3.))
                    .bg(theme.colors.card)
                    .text_color(theme.colors.card_foreground)
                    .border_1()
                    .border_color(theme.colors.border)
                    .rounded(theme.radius.lg)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.space(2.))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .size(theme.space(8.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(theme.radius.md)
                                    .bg(theme.colors.muted)
                                    .flex_shrink_0()
                                    .child(icon(type_icon, 4., theme.colors.muted_foreground, theme)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(theme.space(1.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(task.config.file_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(theme.space(2.))
                                            .text_size(theme.typography.xs.size)
                                            .text_color(theme.colors.muted_foreground)
                                            .child(
                                                Badge::new(task.config.translate_type.short_label())
                                                    .variant(BadgeVariant::Outline),
                                            )
                                            .child(
                                                div()
                                                    .px(theme.space(2.))
                                                    .py(theme.space(0.5))
                                                    .rounded(theme.radius.sm)
                                                    .bg(theme.colors.success.opacity(0.12))
                                                    .text_color(theme.colors.success)
                                                    .child("已完成"),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.space(1.))
                            .flex_shrink_0()
                            .child(with_tooltip(
                                format!("tip.completed.open.{}", dic),
                                "打开文件夹",
                                btn(format!("completed.open.{}", dic))
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::IconSm)
                                    .aria_label("打开文件夹")
                                    .on_click(cx.listener({
                                        let dic = dic.clone();
                                        move |this, _, _, cx| this.open_task_folder(&dic, cx)
                                    }))
                                    .child(icon(
                                        LucideIcon::FolderOpen,
                                        4.,
                                        theme.colors.foreground,
                                        theme,
                                    )),
                            ))
                            .child(with_tooltip(
                                format!("tip.completed.delete.{}", dic),
                                "删除任务",
                                btn(format!("completed.delete.{}", dic))
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::IconSm)
                                    .aria_label("删除任务")
                                    .on_click(cx.listener({
                                        let dic = dic.clone();
                                        move |this, _, _, cx| this.request_remove_task(&dic, cx)
                                    }))
                                    .child(icon(LucideIcon::Trash, 4., theme.colors.destructive, theme)),
                            )),
                    ),
            );
        }
        list.into_any_element()
    }
}
