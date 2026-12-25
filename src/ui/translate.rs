use super::*;

use ai_translator::data::has_failed_data;
use gpuicn::badge::{Badge, BadgeVariant};
use gpuicn::progress::Progress;

impl AppRoot {
    pub(super) fn render_translate(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> impl IntoElement {
        if self.tasks.is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(theme.space(8.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(theme.space(4.))
                        .max_w(theme.space(120.))
                        .text_center()
                        .child(
                            div()
                                .size(theme.space(14.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(theme.radius.xl)
                                .bg(theme.colors.muted)
                                .child(icon(
                                    LucideIcon::Languages,
                                    6.,
                                    theme.colors.muted_foreground,
                                    theme,
                                )),
                        )
                        .child(
                            div()
                                .text_size(theme.typography.lg.size)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("还没有翻译任务"),
                        )
                        .child(
                            div()
                                .text_color(theme.colors.muted_foreground)
                                .child("从文件或文件夹新建翻译任务，支持 MTool 的 json、字幕 srt、文本 txt 以及 Translator++ 导出的 csv 文件夹。"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme.space(3.))
                                .child(
                                    btn("empty.pick-file")
                                        .label("从文件创建")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.pick_task_files(window, cx);
                                        })),
                                )
                                .child(
                                    btn("empty.pick-folder")
                                        .variant(ButtonVariant::Outline)
                                        .label("从文件夹创建")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.pick_task_folder(window, cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element();
        }

        let mut list = div()
            .id("translate.list")
            .size_full()
            .overflow_y_scroll()
            .p(theme.space(4.))
            .flex()
            .flex_col()
            .gap(theme.space(3.));

        for task in &self.tasks {
            list = list.child(self.render_task_card(task, cx, theme));
        }
        list.into_any_element()
    }

    fn render_task_card(
        &self,
        task: &TaskView,
        cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> impl IntoElement {
        let dic = task.dic_name.clone();
        let state = task.config.state;
        let active = self.active_task.as_deref() == Some(dic.as_str());
        let has_failed = has_failed_data(&self.paths, &dic, task.config.translate_type);
        let can_retry = has_failed && matches!(state, TaskState::WaitMerge | TaskState::Pause);

        let type_icon = match task.config.translate_type {
            TranslateType::Kv => LucideIcon::FileCode,
            TranslateType::Tpp => LucideIcon::Layers,
            TranslateType::Srt => LucideIcon::Captions,
            TranslateType::Txt => LucideIcon::FileText,
            TranslateType::Unknow => LucideIcon::File,
        };

        // 顶部信息 + 操作
        let mut header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.space(3.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.space(2.5))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .size(theme.space(9.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius.md)
                            .bg(theme.colors.muted)
                            .flex_shrink_0()
                            .child(icon(type_icon, 4.5, theme.colors.muted_foreground, theme)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme.space(1.))
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(theme.space(2.))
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
                                        Badge::new(task.config.translate_type.short_label())
                                            .variant(BadgeVariant::Outline),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(theme.space(2.))
                                    .text_size(theme.typography.xs.size)
                                    .text_color(theme.colors.muted_foreground)
                                    .child(state_pill(state, theme))
                                    .when(task.config.template_config.is_none(), |el| {
                                        el.child(
                                            div()
                                                .text_color(theme.colors.destructive)
                                                .child("未配置翻译模板"),
                                        )
                                    })
                                    .when_some(task.config.template_config.clone(), |el, tpl| {
                                        el.child(format!("模板：{tpl}"))
                                    }),
                            ),
                    ),
            );

        let mut actions = div()
            .flex()
            .items_center()
            .gap(theme.space(2.))
            .flex_shrink_0();

        // 重试翻译：存在失败内容且可操作时常驻可见
        if can_retry {
            actions = actions.child(
                btn(format!("task.retry.{}", dic))
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Sm)
                    .label("重试翻译")
                    .on_click(cx.listener({
                        let dic = dic.clone();
                        move |this, _, _, cx| this.retranslate_failed(&dic, cx)
                    })),
            );
        }

        // 每行唯一可见主操作
        let primary = match state {
            TaskState::WaitMerge => btn(format!("task.merge.{}", dic))
                .size(ButtonSize::Sm)
                .label("合并")
                .on_click(cx.listener({
                    let dic = dic.clone();
                    move |this, _, _, cx| this.merge_task_action(&dic, cx)
                }))
                .into_any_element(),
            TaskState::Translating | TaskState::Cleaning | TaskState::WaitTranslate => {
                btn(format!("task.pause.{}", dic))
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Sm)
                    .label(if state == TaskState::WaitTranslate { "取消排队" } else { "暂停" })
                    .on_click(cx.listener({
                        let dic = dic.clone();
                        move |this, _, _, cx| this.pause_task(&dic, cx)
                    }))
                    .into_any_element()
            }
            TaskState::WaitPause => btn(format!("task.pausing.{}", dic))
                .variant(ButtonVariant::Outline)
                .size(ButtonSize::Sm)
                .disabled(true)
                .label("正在暂停")
                .into_any_element(),
            TaskState::Merging => btn(format!("task.merging.{}", dic))
                .variant(ButtonVariant::Outline)
                .size(ButtonSize::Sm)
                .disabled(true)
                .label("正在合并")
                .into_any_element(),
            TaskState::Completed => btn(format!("task.done.{}", dic))
                .variant(ButtonVariant::Outline)
                .size(ButtonSize::Sm)
                .disabled(true)
                .label("已完成")
                .into_any_element(),
            TaskState::Initialized | TaskState::Pause => btn(format!("task.start.{}", dic))
                .size(ButtonSize::Sm)
                .label("开始")
                .on_click(cx.listener({
                    let dic = dic.clone();
                    move |this, _, _, cx| this.start_task(&dic, cx)
                }))
                .into_any_element(),
        };
        actions = actions.child(primary);

        // 次要操作收进菜单
        if let Some(menu) = self.task_menus.get(&dic) {
            actions = actions.child(
                Menu::new(menu, "更多操作")
                    .trigger(icon(LucideIcon::Ellipsis, 4., theme.colors.foreground, theme)),
            );
        }

        header = header.child(actions);

        // 进度行
        let progress = task.config.progress.clamp(0.0, 100.0);
        let mut footer = div()
            .flex()
            .items_center()
            .gap(theme.space(3.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Progress::new(format!("progress.{}", dic)).value(progress)),
            )
            .child(
                div()
                    .text_size(theme.typography.xs.size)
                    .text_color(theme.colors.muted_foreground)
                    .child(format!("{progress:.2}%")),
            );
        if matches!(state, TaskState::Translating | TaskState::Cleaning) {
            footer = footer.child(
                div()
                    .text_size(theme.typography.xs.size)
                    .text_color(theme.colors.muted_foreground)
                    .child(format!("{:.2} Tokens/s", task.speed)),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(theme.space(3.))
            .p(theme.space(4.))
            .bg(theme.colors.card)
            .text_color(theme.colors.card_foreground)
            .border_1()
            .border_color(if active {
                theme.colors.primary
            } else {
                theme.colors.border
            })
            .rounded(theme.radius.lg)
            .child(header)
            .child(footer)
    }
}

pub(super) fn state_pill(state: TaskState, theme: &UiTheme) -> impl IntoElement {
    let color = match state {
        TaskState::Initialized => theme.colors.muted_foreground,
        TaskState::Cleaning | TaskState::Merging => theme.colors.info,
        TaskState::WaitTranslate | TaskState::Translating => theme.colors.primary,
        TaskState::WaitPause | TaskState::WaitMerge => theme.colors.warning,
        TaskState::Pause => theme.colors.muted_foreground,
        TaskState::Completed => theme.colors.success,
    };
    div()
        .px(theme.space(2.))
        .py(theme.space(0.5))
        .rounded(theme.radius.sm)
        .bg(color.opacity(0.12))
        .text_color(color)
        .font_weight(FontWeight::MEDIUM)
        .child(state.label())
}
