//! Unified Extensions view (`ISSUE-005`): dual top tabs hosting Steam Userscripts (`脚本`)
//! and Native Steam Card Farming (`挂卡`) under one sleek sidebar entry.

use nsh_core::prelude::*;

use crate::store::{self, ExtensionsTab};
use crate::ui::{
    BorderRole, SurfaceRole, ValueTone, border_color, filter_chip, status_badge, surface_color,
};

use super::{farming_view, scripts_view};

pub fn extensions_view() -> impl IntoElement {
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(
            view()
                .w_full()
                .px_6()
                .pt_4()
                .pb_2p5()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .border_b_1()
                .border_color(move || border_color(BorderRole::Subtle))
                .bg(move || surface_color(SurfaceRole::Base))
                .child(
                    view()
                        .test_id("extensions-tabs")
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(filter_chip(
                            move || store::extensions_tab() == ExtensionsTab::Scripts,
                            "脚本",
                            || store::set_extensions_tab(ExtensionsTab::Scripts),
                        ))
                        .child(filter_chip(
                            move || store::extensions_tab() == ExtensionsTab::Farming,
                            "挂卡",
                            || store::set_extensions_tab(ExtensionsTab::Farming),
                        )),
                )
                .child(when(
                    move || store::farming_snapshot().running,
                    || status_badge("挂卡运行中", ValueTone::Ok),
                )),
        )
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .child(when(
                    move || store::extensions_tab() == ExtensionsTab::Scripts,
                    scripts_view,
                ))
                .child(when(
                    move || store::extensions_tab() == ExtensionsTab::Farming,
                    farming_view,
                )),
        )
}
