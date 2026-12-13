//! Modal overlays for editing and removing Steam accounts.

use nsh_core::prelude::*;

use crate::accounts::PersonaState;
use crate::store;
use crate::ui::{
    action, confirm_dialog, filter_chip, modal_dialog, mono_font, text_color_role, text_field,
    ButtonKind, TextRole,
};

use super::field_label;

/// Modal dialog to edit a Steam account's remark, preferred persona state, and launch arguments.
pub fn account_editor_overlay() -> impl IntoElement {
    when(
        move || store::account_editor_target().is_some(),
        || {
            let Some(acc) = store::account_editor_target() else {
                return view().into_element();
            };
            let remark_sig = signal(acc.remark.clone());
            let args_sig = signal(acc.custom_launch_args.clone());
            let state_sig = signal(acc.preferred_state);
            let steam_id64 = acc.steam_id64.clone();
            let display_name = if acc.persona_name.is_empty() {
                acc.account_name.clone()
            } else {
                acc.persona_name.clone()
            };

            modal_dialog(
                460.0,
                store::close_account_editor,
                view()
                    .gap_3()
                    .child(
                        text(format!("编辑账号设置 — {display_name}"))
                            .role(AccessibilityRole::Header)
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || text_color_role(TextRole::Primary)),
                    )
                    .child(
                        text(format!(
                            "SteamID64：{} · 账号：{}",
                            acc.steam_id64, acc.account_name
                        ))
                        .text_xs()
                        .font_family(mono_font)
                        .tabular_nums()
                        .text_color(move || text_color_role(TextRole::Secondary)),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(field_label("自定义备注"))
                            .child(text_field(
                                move || remark_sig.get(),
                                "例如 主号 / 国区小号 / 挂卡专用",
                                move |v| remark_sig.set(v.to_owned()),
                            )),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(field_label("默认登录后在线状态"))
                            .child(
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap_1p5()
                                    .children(PersonaState::all().iter().copied().map(move |st| {
                                        filter_chip(
                                            move || state_sig.get() == st,
                                            st.label_zh(),
                                            move || state_sig.set(st),
                                        )
                                    })),
                            ),
                    )
                    .child(
                        view()
                            .gap_1()
                            .child(field_label("自定义启动参数（传给 steam.exe）"))
                            .child(text_field(
                                move || args_sig.get(),
                                "例如 -silent -noverifyfiles -bigpicture",
                                move |v| args_sig.set(v.to_owned()),
                            )),
                    )
                    .child(
                        view()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(action(
                                ButtonKind::Secondary,
                                "取消",
                                store::close_account_editor,
                            ))
                            .child(action(ButtonKind::Primary, "保存设置", move || {
                                store::save_account_override(
                                    steam_id64.clone(),
                                    remark_sig.get_untracked(),
                                    args_sig.get_untracked(),
                                    state_sig.get_untracked(),
                                );
                                store::close_account_editor();
                            })),
                    ),
            )
            .into_element()
        },
    )
}

/// Confirmation dialog before removing a Steam account entry from `loginusers.vdf`.
pub fn confirm_remove_account_overlay() -> impl IntoElement {
    when(
        move || store::confirm_remove_account_target().is_some(),
        || {
            let Some(acc) = store::confirm_remove_account_target_untracked() else {
                return view().into_element();
            };
            let display = if acc.persona_name.is_empty() {
                acc.account_name.clone()
            } else {
                acc.persona_name.clone()
            };
            let acc_confirm = acc.clone();
            let desc = if store::is_steam_running() {
                "此操作会备份并修改 Steam 的 loginusers.vdf，移除该账号的本地免密登录记录（不会影响云端账号或已安装游戏）。注意：当前检测到 Steam 正在运行，若移除的是正在登录的账号，Steam 退出时可能会重新写入记录。"
            } else {
                "此操作会备份并修改 Steam 的 loginusers.vdf，移除该账号的本地免密登录记录（不会影响云端账号或已安装游戏）。"
            };
            confirm_dialog(
                420.0,
                true,
                format!("确认移除登录记录：{display}"),
                desc,
                None,
                "取消",
                "确认移除",
                ButtonKind::Destructive,
                store::close_remove_account_confirm,
                move || {
                    store::close_remove_account_confirm();
                    store::remove_steam_account(acc_confirm.clone());
                },
            )
            .into_element()
        },
    )
}
