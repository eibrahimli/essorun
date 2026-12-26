//! Shared building blocks for the Mac app.
//!
//! Give each control a stable ID and its label, then set its look and handlers,
//! as in `Button::new("allow", "Allow").main().on_click(handler)`.
//! Use `RenderOnce` for blocks without their own state. The caller owns the
//! state and handlers. Use `look` for colours, text and icons.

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
