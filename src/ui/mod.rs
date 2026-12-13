//! Baozi UI layer: re-exports the shared Bento design system and adds Baozi-specific
//! clean layout primitives (vertical navigation rail, page banner, underline tabs,
//! overflow menu triggers, and conditional inline notice strips) backed by
//! Bento 2.0 semantic roles and reactive Motion 2.0 presets.

pub use bento::ui::color;
pub use bento::ui::*;

pub mod icons;

use bento::motion::{
    effective_duration_for, effective_scale, is_reduced_motion, MotionToken, PRESS_SCALE,
};
use nsh_base::{button as base_button, menu_item, theme, MenuItemElement};
use nsh_core::prelude::*;

/// Compact vertical navigation rail item (icon stacked above short label, with left
/// primary indicator bar when active), matching Bento 2.0 `E01` + `H`/`P`/`S` motion.
pub fn nav_rail_item(
    selected: impl Fn() -> bool + Copy + 'static,
    icon_markup: &'static str,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    base_button()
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
        .rounded(move || radius_tier(RadiusTier::Md))
        .style_when(selected, |s| s.bg(move || control_color(ControlRole::Selected)))
        .hover(move |s| {
            // Rail sits on an Inset-tone sidebar, so hover uses Raised for clear contrast.
            s.bg(move || {
                if selected() {
                    control_color(ControlRole::Selected)
                } else {
                    surface_color(SurfaceRole::Raised)
                }
            })
        })
        .active(|s| s.scale(move || effective_scale(PRESS_SCALE)))
        .transition()
        .ease_out()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .focus_visible(focus_ring)
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .w(px(3.0))
                .h(move || px(if selected() { 22.0 } else { 8.0 }))
                .rounded_full()
                .bg(move || theme().primary)
                .opacity(move || if selected() { 1.0_f32 } else { 0.0_f32 })
                .transition()
                .ease_in_out()
                .duration(move || effective_duration_for(MotionToken::Selection)),
        )
        .child(icons::svg_icon(icon_markup, 18.0, move || {
            if selected() {
                theme().primary
            } else {
                text_color_role(TextRole::Secondary)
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
                        s.text_color(move || text_color_role(TextRole::Secondary))
                    }
                }),
        )
}

/// Clean, borderless page header with a soft 44×44 feature icon tile, bold title,
/// single-line muted subtitle, and right-aligned action cluster (`I02`).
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
                        .rounded(move || radius_tier(RadiusTier::Lg))
                        .border_1()
                        .border_color(move || border_color(BorderRole::Subtle))
                        .bg(move || control_color(ControlRole::Selected))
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
                                .text_xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || text_color_role(TextRole::Primary)),
                        )
                        .child(
                            text(subtitle)
                                .text_xs()
                                .number_of_lines(1)
                                .text_color(move || text_color_role(TextRole::Secondary)),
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
        .border_color(move || border_color(BorderRole::Subtle))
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

/// Single tab button inside [`underline_tab_bar`] with a crisp 2px primary bottom underline (`E01` + `S`).
pub fn underline_tab(
    active: impl Fn() -> bool + Copy + 'static,
    label: impl IntoReactive<SharedString>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    base_button()
        .on_press(on_press)
        .selected(active)
        .h(px(ControlDensity::Standard.control_height()))
        .px_3()
        .relative()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(move || radius_tier(RadiusTier::Sm))
        .hover(move |s| {
            s.bg(move || {
                if active() {
                    control_color(ControlRole::Selected).opacity(0.45)
                } else {
                    surface_color(SurfaceRole::Inset)
                }
            })
        })
        .active(|s| s.scale(move || effective_scale(PRESS_SCALE)))
        .transition()
        .ease_out()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .focus_visible(focus_ring)
        .child(
            text(label)
                .text_sm()
                .style_with(move |s| {
                    if active() {
                        s.font_weight(FontWeight::MEDIUM)
                            .text_color(move || text_color_role(TextRole::Primary))
                    } else {
                        s.text_color(move || text_color_role(TextRole::Secondary))
                    }
                }),
        )
        .child(
            view()
                .absolute()
                .left(px(8.0))
                .right(px(8.0))
                .bottom(px(0.0))
                .h(px(2.0))
                .rounded_full()
                .bg(move || theme().primary)
                .opacity(move || if active() { 1.0_f32 } else { 0.0_f32 })
                .transition_opacity()
                .ease_in_out()
                .duration(move || effective_duration_for(MotionToken::Selection)),
        )
}

/// Quiet 28×28 `...` overflow trigger view for `styled_menu().trigger(...)` (`A02`/`D01`).
pub fn more_menu_trigger(a11y_label: &'static str) -> View {
    let size = ControlDensity::Compact.control_height();
    view()
        .label(a11y_label)
        .w(px(size))
        .h(px(size))
        .items_center()
        .justify_center()
        .rounded(move || radius_tier(RadiusTier::Md))
        .hover(|s| s.bg(move || control_color(ControlRole::Hover)))
        .active(|s| s.bg(move || control_color(ControlRole::Pressed)))
        .transition_colors()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .focus_visible(focus_ring)
        .child(icons::svg_icon(icons::MORE_HORIZONTAL, 15.0, move || {
            text_color_role(TextRole::Secondary)
        }))
}

/// Quiet icon+label trigger view for toolbar dropdown menus (e.g. `加速设置`) (`A02`/`D01`).
pub fn menu_button_trigger(icon_markup: &'static str, label: &'static str) -> View {
    view()
        .label(label)
        .h(px(ControlDensity::Standard.control_height()))
        .px_3()
        .flex_row()
        .items_center()
        .gap_1p5()
        .rounded(move || radius_tier(RadiusTier::Md))
        .border_1()
        .border_color(move || border_color(BorderRole::Subtle))
        .bg(move || surface_color(SurfaceRole::Base))
        .hover(|s| s.bg(move || surface_color(SurfaceRole::Inset)))
        .active(|s| s.bg(move || control_color(ControlRole::Pressed)))
        .transition_colors()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .focus_visible(focus_ring)
        .child(icons::svg_icon(icon_markup, 14.0, move || {
            text_color_role(TextRole::Secondary)
        }))
        .child(
            text(label)
                .text_sm()
                .text_color(move || text_color_role(TextRole::Primary)),
        )
}

/// Destructive styled menu item for `styled_menu()` (`D02`).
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
        .rounded(move || radius_tier(RadiusTier::Sm))
        .hover(|s| s.bg(move || theme().destructive.opacity(0.12)))
        .focus(|s| s.bg(move || theme().destructive.opacity(0.12)))
        .active(|s| s.bg(move || theme().destructive.opacity(0.18)))
        .transition_colors()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .child(
            view()
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .child(icons::svg_icon(icons::TRASH, 14.0, move || {
                    ValueTone::Bad.foreground_color()
                })),
        )
        .child(
            text(label)
                .text_xs()
                .text_color(move || ValueTone::Bad.foreground_color()),
        )
}

/// Primary or destructive 34pt CTA with a fixed leading 16pt icon slot and reactive busy spinner (`A01` `H`/`P`/`G->B`).
pub fn action_busy_with_icon(
    kind: ButtonKind,
    icon_markup: &'static str,
    label: impl IntoReactive<SharedString>,
    busy: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    build_action_with_icon(kind, icon_markup, label, None, busy, busy, on_press)
}

/// Standard 34pt icon CTA exposing an [`ElementRef`] for keyboard focus restoration (`A01`/`I07`).
pub fn action_with_icon_ref(
    kind: ButtonKind,
    icon_markup: &'static str,
    label: impl IntoReactive<SharedString>,
    el_ref: &ElementRef,
    disabled: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    build_action_with_icon(
        kind,
        icon_markup,
        label,
        Some(el_ref),
        disabled,
        || false,
        on_press,
    )
}

fn build_action_with_icon(
    kind: ButtonKind,
    icon_markup: &'static str,
    label: impl IntoReactive<SharedString>,
    el_ref: Option<&ElementRef>,
    disabled: impl Fn() -> bool + 'static,
    busy: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let mut base = base_button()
        .on_press(on_press)
        .disabled(disabled)
        .busy(busy)
        .h(px(ControlDensity::Standard.control_height()))
        .px_4()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded(move || radius_tier(RadiusTier::Md))
        .transition()
        .ease_out()
        .duration(move || effective_duration_for(MotionToken::Hover))
        .active(|s| s.scale(move || effective_scale(PRESS_SCALE)))
        .focus_visible(focus_ring)
        .disabled_style(|s| s.opacity(0.45));
    if let Some(r) = el_ref {
        base = base.element_ref(r);
    }

    let leading_slot = move |fg: fn() -> AdaptiveColor| {
        view()
            .w(px(16.0))
            .h(px(16.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(when(busy, move || {
                view()
                    .size(px(16.0))
                    .items_center()
                    .justify_center()
                    .style_when(move || !is_reduced_motion(), |s| s.animate_spin())
                    .child(icons::svg_icon(icons::ROTATE_CW, 15.0, fg))
            }))
            .child(when(
                move || !busy(),
                move || icons::svg_icon(icon_markup, 15.0, fg),
            ))
    };

    match kind {
        ButtonKind::Primary => base
            .bg(move || theme().primary)
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.85))
            .child(leading_slot(|| theme().primary_foreground))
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
            .child(leading_slot(|| color("destructive-foreground")))
            .child(
                text(label)
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || color("destructive-foreground")),
            ),
        _ => base
            .border_1()
            .border_color(move || border_color(BorderRole::Subtle))
            .bg(move || surface_color(SurfaceRole::Base))
            .hover(|s| s.bg(move || control_color(ControlRole::Hover)))
            .active(|s| s.bg(move || control_color(ControlRole::Pressed)))
            .child(leading_slot(|| theme().foreground))
            .child(
                text(label)
                    .text_sm()
                    .text_color(move || text_color_role(TextRole::Primary)),
            ),
    }
}

/// Slim, single-line conditional notice strip using Bento 2.0 `status/*/surface` & `foreground` roles (`I04`/`L`).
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
        .rounded(move || radius_tier(RadiusTier::Md))
        .border_1()
        .border_color(move || tone.foreground_color().opacity(0.35))
        .bg(move || tone.surface_color())
        .transition_colors()
        .duration(move || effective_duration_for(MotionToken::Swap))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap_2()
                .child(icons::svg_icon(icon_markup, 15.0, move || {
                    tone.foreground_color()
                }))
                .child(
                    text(message)
                        .text_xs()
                        .number_of_lines(1)
                        .text_color(move || text_color_role(TextRole::Primary)),
                ),
        )
        .child(view().flex_shrink_0().child(trailing_action))
}
