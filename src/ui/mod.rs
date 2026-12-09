//! Baozi UI layer: re-exports the shared Bento design system and adds Baozi-specific
//! clean layout primitives (vertical navigation rail, page banner, underline tabs,
//! overflow menu triggers, and conditional inline notice strips).

pub use bento::ui::color;
pub use bento::ui::*;

pub mod icons;

use nsh_base::{button as base_button, menu_item, theme, MenuItemElement};
use nsh_core::prelude::*;

/// Compact vertical navigation rail item (icon stacked above short label, with left
/// primary indicator bar when active), matching Watt Toolkit's calm rail ergonomics.
pub fn nav_rail_item(
    selected: impl Fn() -> bool + Copy + 'static,
    icon_markup: &'static str,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let mut btn = base_button()
        .on_press(on_press)
        .selected(selected)
        .accessibility_label(label)
        .w_full()
        .h(px(56.0))
        .px_1()
        .relative()
        .items_center()
        .justify_center()
        .gap(px(4.0))
        .rounded(radius)
        .style_when(selected, |s| s.bg(move || theme().accent))
        .hover(move |s| {
            s.bg(move || {
                if selected() {
                    theme().accent
                } else {
                    theme().muted
                }
            })
        })
        .transition_transform()
        .duration(move || if reduce_motion() { 0.0 } else { MOTION_FAST_MS })
        .focus_visible(focus_ring);
    if !reduce_motion() {
        btn = btn.active(|s| s.scale(0.96));
    }
    btn
        .child(when(selected, || {
            view()
                .absolute()
                .left(px(0.0))
                .w(px(3.0))
                .h(px(22.0))
                .rounded_full()
                .bg(move || theme().primary)
        }))
        .child(icons::svg_icon(icon_markup, 19.0, move || {
            if selected() {
                theme().primary
            } else {
                theme().muted_foreground
            }
        }))
        .child(
            text(label)
                .number_of_lines(1)
                .text_xs()
                .style_with(move |s| {
                    if selected() {
                        s.font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().accent_foreground)
                    } else {
                        s.text_color(move || theme().muted_foreground)
                    }
                }),
        )
}

/// Clean, borderless page header with a soft 44×44 feature icon tile, bold title,
/// single-line muted subtitle, and right-aligned action cluster.
pub fn page_banner(
    icon_markup: &'static str,
    title: &'static str,
    subtitle: &'static str,
    actions: impl IntoElement,
) -> impl IntoElement {
    view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap_3p5()
                .child(
                    view()
                        .w(px(44.0))
                        .h(px(44.0))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().accent)
                        .child(icons::svg_icon(icon_markup, 22.0, move || theme().primary)),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(
                            text(title)
                                .role(AccessibilityRole::Header)
                                .text_lg()
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || theme().foreground),
                        )
                        .child(
                            text(subtitle)
                                .text_xs()
                                .number_of_lines(1)
                                .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
        .child(
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap_2()
                .child(actions),
        )
}

/// Horizontal underline tab bar with a clean 1pt hairline bottom rule and optional trailing slot.
pub fn underline_tab_bar(tabs: impl IntoElement, trailing: impl IntoElement) -> impl IntoElement {
    view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .border_b_1()
        .border_color(move || theme().border)
        .child(view().flex_row().items_center().gap_1().child(tabs))
        .child(
            view()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .gap_2()
                .pb_1()
                .child(trailing),
        )
}

/// Single tab button inside [`underline_tab_bar`] with a crisp 2px primary bottom underline.
pub fn underline_tab(
    active: impl Fn() -> bool + Copy + 'static,
    label: impl IntoReactive<SharedString>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let mut btn = base_button()
        .on_press(on_press)
        .selected(active)
        .h(px(34.0))
        .px_3()
        .relative()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().muted))
        .transition_transform()
        .duration(move || if reduce_motion() { 0.0 } else { MOTION_FAST_MS })
        .focus_visible(focus_ring);
    if !reduce_motion() {
        btn = btn.active(|s| s.scale(0.98));
    }
    btn
        .child(
            text(label)
                .text_sm()
                .style_with(move |s| {
                    if active() {
                        s.font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground)
                    } else {
                        s.text_color(move || theme().muted_foreground)
                    }
                }),
        )
        .child(when(active, || {
            view()
                .absolute()
                .left(px(8.0))
                .right(px(8.0))
                .bottom(px(0.0))
                .h(px(2.0))
                .rounded_full()
                .bg(move || theme().primary)
        }))
}

/// Quiet 28×28 `...` overflow trigger view for `styled_menu().trigger(...)`.
pub fn more_menu_trigger(a11y_label: &'static str) -> View {
    view()
        .label(a11y_label)
        .w(px(28.0))
        .h(px(28.0))
        .items_center()
        .justify_center()
        .rounded(radius)
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.bg(move || theme().muted))
        .focus_visible(focus_ring)
        .child(icons::svg_icon(icons::MORE_HORIZONTAL, 15.0, move || {
            theme().muted_foreground
        }))
}

/// Quiet icon+label trigger view for toolbar dropdown menus (e.g. `加速设置`).
pub fn menu_button_trigger(icon_markup: &'static str, label: &'static str) -> View {
    view()
        .label(label)
        .h(px(32.0))
        .px(px(10.0))
        .flex_row()
        .items_center()
        .gap_1p5()
        .rounded(radius)
        .hover(|s| s.bg(move || theme().accent))
        .active(|s| s.bg(move || theme().muted))
        .focus_visible(focus_ring)
        .child(icons::svg_icon(icon_markup, 14.0, move || {
            theme().muted_foreground
        }))
        .child(
            text(label)
                .text_sm()
                .text_color(move || theme().foreground),
        )
}

/// Destructive styled menu item for `styled_menu()`.
pub fn destructive_menu_item(
    label: impl IntoReactive<SharedString>,
    on_select: impl Fn() + 'static,
) -> MenuItemElement {
    menu_item()
        .on_select(on_select)
        .h(px(30.0))
        .px_2()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded(px(6.0))
        .hover(|s| s.bg(move || theme().accent))
        .focus(|s| s.bg(move || theme().accent))
        .active(|s| s.bg(move || theme().muted))
        .child(
            text(label)
                .text_xs()
                .text_color(move || theme().destructive),
        )
}

/// Primary or destructive 32pt CTA with a leading 14pt icon and reactive busy state.
pub fn action_busy_with_icon(
    kind: ButtonKind,
    icon_markup: &'static str,
    label: impl IntoReactive<SharedString>,
    busy: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let mut base = base_button()
        .on_press(on_press)
        .disabled(busy)
        .busy(busy)
        .h(px(34.0))
        .px_4()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded(radius)
        .transition_transform()
        .duration(move || if reduce_motion() { 0.0 } else { MOTION_FAST_MS })
        .focus_visible(focus_ring)
        .disabled_style(|s| s.opacity(0.45));
    if !reduce_motion() {
        base = base.active(|s| s.scale(0.97));
    }

    match kind {
        ButtonKind::Primary => base
            .bg(move || theme().primary)
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.85))
            .child(icons::svg_icon(icon_markup, 14.0, move || {
                theme().primary_foreground
            }))
            .child(
                text(label)
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().primary_foreground),
            ),
        ButtonKind::Destructive => base
            .bg(move || theme().destructive)
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.85))
            .child(icons::svg_icon(icon_markup, 14.0, move || {
                color("destructive-foreground")
            }))
            .child(
                text(label)
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || color("destructive-foreground")),
            ),
        _ => base
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().background)
            .hover(|s| s.bg(move || theme().accent))
            .active(|s| s.bg(move || theme().muted))
            .child(icons::svg_icon(icon_markup, 14.0, move || {
                theme().foreground
            }))
            .child(
                text(label)
                    .text_sm()
                    .text_color(move || theme().foreground),
            ),
    }
}

/// Slim, single-line conditional notice strip (shown only when user action is required).
pub fn inline_notice_bar(
    tone: ValueTone,
    icon_markup: &'static str,
    message: impl IntoReactive<SharedString>,
    trailing_action: impl IntoElement,
) -> impl IntoElement {
    view()
        .w_full()
        .px_3p5()
        .py_2()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .rounded(radius)
        .border_1()
        .border_color(move || tone.color().opacity(0.35))
        .bg(move || tone.color().opacity(0.08))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap_2()
                .child(icons::svg_icon(icon_markup, 15.0, move || tone.color()))
                .child(
                    text(message)
                        .text_xs()
                        .number_of_lines(1)
                        .text_color(move || theme().foreground),
                ),
        )
        .child(view().flex_shrink_0().child(trailing_action))
}
