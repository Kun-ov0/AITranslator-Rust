use super::*;

impl AppRoot {
    pub(super) fn render_logs(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
        theme: &UiTheme,
    ) -> impl IntoElement {
        let mut list = div()
            .id("logs.list")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.log_scroll)
            .p(theme.space(4.))
            .flex()
            .flex_col()
            .gap(theme.space(1.));

        if self.logs.is_empty() {
            list = list.child(
                div()
                    .text_color(theme.colors.muted_foreground)
                    .child("暂无日志"),
            );
        } else {
            for line in &self.logs {
                list = list.child(
                    div()
                        .font_family(theme.fonts.mono.clone())
                        .text_size(theme.typography.xs.size)
                        .line_height(theme.typography.sm.line_height)
                        .text_color(theme.colors.foreground)
                        .whitespace_normal()
                        .child(line.clone()),
                );
            }
        }

        div()
            .size_full()
            .p(theme.space(4.))
            .child(
                div()
                    .size_full()
                    .bg(theme.colors.card)
                    .border_1()
                    .border_color(theme.colors.border)
                    .rounded(theme.radius.lg)
                    .child(list),
            )
            .into_any_element()
    }
}
