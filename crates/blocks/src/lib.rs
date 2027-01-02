//! Shared building blocks for the Mac app.
//!
//! Start with `new(id, label, ...)` and give each control a stable ID.
//! Pass caller-owned state with `selected(bool)`, `open(bool)` and `disabled(bool)`.
//! Use `on_click(&ClickEvent, window, cx)` for actions and
//! `on_change(&new_value, window, cx)` for changes. A context menu handler gets
//! the pointer position, or `None` for a keyboard request.
//! Use `look` for colours, text, icons and keyboard focus.

#![cfg(target_os = "macos")]

extern crate gpui_kit as gpui;

pub mod button;
pub mod icon_button;
pub mod look;
pub mod status;

#[cfg(feature = "testing")]
pub mod testing;

pub mod attachments;
pub mod big_choice;
mod card;
pub mod checkbox;
pub mod choice;
pub mod code_line;
pub mod command_box;
pub mod comment_box;
pub mod dialog;
pub mod drag;
pub mod fact_row;
pub mod field;
pub mod file_row;
pub mod job_row;
pub mod list_row;
pub mod look_card;
pub mod machine_row;
pub mod menu;
pub mod message_box;
pub mod new_session_row;
pub mod notice;
pub mod notification;
pub mod option;
pub mod output_box;
pub mod permission;
pub mod problem;
pub mod project_row;
pub mod queued_message;
pub mod recovery_word;
pub mod row_button;
pub mod section_row;
pub mod segments;
pub mod setting_row;
pub mod settings_row;
pub mod switch;
pub mod tab;
pub mod tab_row;
pub mod table_row;
pub mod tool_button;
