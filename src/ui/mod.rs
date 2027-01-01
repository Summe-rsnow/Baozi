//! Baozi UI layer: re-exports the shared Bento design system and adds Baozi-specific
//! clean layout primitives (vertical navigation rail, page banner, underline tabs,
//! overflow menu triggers, and conditional inline notice strips) backed by
//! Bento 2.0 semantic roles and reactive Motion 2.0 presets.

pub use bento::ui::color;
pub use bento::ui::*;

pub mod icons;

use bento::motion::{MotionToken, PRESS_SCALE, effective_duration_for, effective_scale};
use nsh_base::{button as base_button, theme};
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
        .style_when(selected, |s| {
            s.bg(move || control_color(ControlRole::Selected))
        })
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
        .child(text(label).text_sm().style_with(move |s| {
            if active() {
                s.font_weight(FontWeight::MEDIUM)
                    .text_color(move || text_color_role(TextRole::Primary))
            } else {
                s.text_color(move || text_color_role(TextRole::Secondary))
            }
        }))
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
