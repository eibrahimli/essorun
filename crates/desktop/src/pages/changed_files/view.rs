use super::{ChangedFiles, Scope};
use essorun_blocks::{
    button::Button,
    code_line::CodeLine,
    file_row::FileRow,
    icon_button::IconButton,
    look::{Icon, TextStyle, VisibleText, colours, text::Spacing},
    menu::{Menu, MenuRow, MenuSide},
    row_button::RowButton,
};
use gpui_kit::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ListOffset, ParentElement, Render,
    Role, StatefulInteractiveElement, Styled, TestSupportExt as _, Window,
    base::{self, ElementExt as _},
    div, list,
    prelude::FluentBuilder as _,
    px,
};
use std::rc::Rc;

const SIDE_BY_SIDE: f32 = 720.;

fn count(added: u32, removed: u32) -> String {
    match (added, removed) {
        (0, 0) => String::new(),
        (0, n) => format!("−{n}"),
        (n, 0) => format!("+{n}"),
        (a, d) => format!("+{a} −{d}"),
    }
}

impl ChangedFiles {
    fn wide(&self) -> bool {
        self.bounds.size.width >= px(SIDE_BY_SIDE)
    }
    fn header(&self, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let mut added = 0u32;
        let mut removed = 0u32;
        for &i in &self.visible {
            added = added.saturating_add(self.files[i].added);
            removed = removed.saturating_add(self.files[i].removed);
        }
        let total = self.visible.len();
        let noun = if total == 1 { "file" } else { "files" };
        let numbers = count(added, removed);
        let summary = if self.loading.is_some() {
            "Loading…".to_string()
        } else if self.failure.is_some() && self.files.is_empty() {
            String::new()
        } else if numbers.is_empty() {
            format!("{total} {noun}")
        } else {
            format!("{total} {noun}, {numbers}")
        };
        let title = self.state.read(cx).session_title(&self.key);
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(37.))
            .pl(px(16.))
            .pr(px(12.))
            .gap(px(8.))
            .border_b_1()
            .border_color(c.line)
            .child(
                TextStyle::Text12Strong
                    .line(VisibleText::new(title).display(), c.text)
                    .flex_1(),
            )
            .child(
                TextStyle::Text12
                    .line(summary.clone(), c.text_faint)
                    .flex_none()
                    .id("review-summary")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(summary),
            )
    }

    fn toolbar(&self, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let available = self.scopes.available(&self.files);
        let open = self.menu.read(cx).is_open() && available;
        let mut toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(38.))
            .gap(px(3.))
            .px(px(10.))
            .border_b_1()
            .border_color(c.line);
        if available {
            let trigger = RowButton::new("review-filter", self.scope.label())
                .open(open)
                .on_click(cx.listener(|page, _, window, cx| {
                    page.menu.update(cx, |menu, cx| {
                        menu.open_below(MenuSide::Left, px(4.), window, cx)
                    })
                }));
            toolbar = toolbar.child(self.menu.read(cx).anchor(trigger));
        } else {
            toolbar = toolbar.child(
                TextStyle::Text12Medium
                    .line("All changes", c.text_quiet)
                    .pl(px(6.))
                    .pr(px(5.))
                    .id("review-all")
                    .test_support()
                    .role(Role::Label)
                    .aria_label("All changes"),
            );
        }
        let current = self.visible.iter().position(|&i| Some(i) == self.selected);
        let selected = self
            .file()
            .map(|file| file.path.rsplit('/').next().unwrap_or_default())
            .unwrap_or_default();
        let position = current.map_or(String::new(), |i| {
            format!("{} / {}", i + 1, self.visible.len())
        });
        toolbar = toolbar
            .child(
                IconButton::new(
                    "review-toggle",
                    "Show file list",
                    if self.wide() {
                        Icon::Split
                    } else {
                        Icon::SplitDown
                    },
                )
                .open(self.show_files)
                .on_click(cx.listener(|page, _, _, cx| {
                    page.show_files = !page.show_files;
                    page.code.remeasure();
                    cx.notify();
                })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_end()
                    .overflow_hidden()
                    .when(self.bounds.size.width > px(380.), |e| {
                        e.child(
                            TextStyle::Text12Medium
                                .line(VisibleText::new(selected).display(), c.text),
                        )
                    }),
            )
            .child(
                TextStyle::Text12
                    .line(position, c.text_faint)
                    .flex_none()
                    .mx(px(3.)),
            );
        for (id, label, icon, item) in [
            (
                "review-previous",
                "Previous file",
                Icon::Up,
                current.and_then(|i| i.checked_sub(1)),
            ),
            (
                "review-next",
                "Next file",
                Icon::Down,
                current.map(|i| i + 1),
            ),
        ] {
            let target = item.and_then(|i| self.visible.get(i)).copied();
            toolbar = toolbar.child(
                IconButton::new(id, label, icon)
                    .disabled(target.is_none())
                    .on_click(cx.listener(move |page, _, _, cx| {
                        if let Some(id) = target {
                            page.select(Some(id));
                            cx.notify();
                        }
                    })),
            );
        }
        if open {
            let mut menu = Menu::new("review-scopes", "Changed files filter", px(188.));
            for scope in [Scope::All, Scope::Session, Scope::Last] {
                let total = self
                    .files
                    .iter()
                    .filter(|file| self.scopes.includes(scope, &file.path))
                    .count();
                menu = menu.row(
                    MenuRow::new(format!("scope-{scope:?}"), scope.label())
                        .detail(total.to_string())
                        .selected(scope == self.scope)
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.filter(scope);
                            cx.notify();
                        })),
                );
            }
            toolbar = toolbar.child(menu.overlay(&self.menu));
        }
        toolbar
    }

    fn file_list(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let c = colours(cx);
        let wide = self.wide();
        let height = (self.bounds.size.height - px(75.)) * 0.4;
        let rows = self.visible.iter().map(|&i| {
            let file = &self.files[i];
            let (path, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
            let stat = if file.patch.is_none() {
                "Binary".to_string()
            } else {
                count(file.added, file.removed)
            };
            FileRow::new(
                ("changed-file", i),
                VisibleText::new(name).display(),
                VisibleText::new(path).display(),
                stat,
            )
            .stacked(wide)
            .selected(self.selected == Some(i))
            .on_click(cx.listener(move |page, _, _, cx| {
                page.select(Some(i));
                cx.notify();
            }))
        });
        let panel = div()
            .id("review-files")
            .role(Role::ScrollView)
            .aria_label("File list")
            .test_support()
            .flex_none()
            .border_color(c.line)
            .min_h_0()
            .py(px(7.))
            .px(px(if wide { 7. } else { 11. }))
            .when(wide, |d| {
                d.w(px(216.)).h_full().bg(c.list_background).border_r_1()
            })
            .when(!wide, |d| {
                d.w_full()
                    .max_h(height.clamp(px(36.), px(119.)))
                    .border_b_1()
            })
            .overflow_y_scroll()
            .track_scroll(&self.files_scroll)
            .children(rows);
        base::Scrollbar::bind_scroll_parent(
            panel,
            Rc::new(self.files_scroll.clone()),
            base::ScrollbarAxis::Vertical,
        )
    }

    fn row(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some((line, file)) = self.rows.get(index).zip(self.file()) else {
            return div().into_any_element();
        };
        let text = &file.patch.as_deref().unwrap_or_default()[line.text.clone()];
        let target = line.target(file);
        let here = target.is_some()
            && self.comment.as_ref().map(|comment| &comment.line) == target.as_ref();
        let code = CodeLine::new(
            ("diff-line", index),
            line.number,
            line.kind,
            text.to_owned(),
        )
        .wrap()
        .when_some(target, |row, target| {
            row.on_click(cx.listener(move |page, _, window, cx| {
                page.open_comment(target.clone(), true, window, cx);
            }))
        });
        div()
            .w_full()
            .child(code)
            .when(here, |row| {
                row.child(
                    div()
                        .pl(px(if self.bounds.size.width < px(400.) {
                            10.
                        } else {
                            59.
                        }))
                        .pr(px(20.))
                        .child(self.comment_box(cx)),
                )
            })
            .into_any_element()
    }

    fn diff(&self, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let area = div()
            .id("review-diff")
            .role(Role::ScrollView)
            .aria_label("File changes")
            .test_support()
            .min_h_0()
            .min_w_0()
            .flex_1()
            .overflow_hidden();
        let message = match self.file() {
            None if self.failure.is_some() => return div(),
            None if self.loading.is_some() => "Loading changes…",
            None => "No changed files.",
            Some(file) if file.patch.is_none() => "No text preview for this file.",
            Some(_) if self.rows.is_empty() => "No changed lines.",
            _ => {
                return div().flex().min_w_0().min_h_0().flex_1().child(
                    area.child(
                        list(self.code.clone(), cx.processor(Self::row))
                            .pt(px(9.))
                            .pb(px(10.))
                            .size_full(),
                    ),
                );
            }
        };
        div()
            .p(px(12.))
            .child(TextStyle::Text13.line(message, c.text_quiet))
    }
}

impl Render for ChangedFiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.weak_entity();
        let old = self.bounds;
        let keys = self.code.clone();
        let focus = self.focus.clone();
        let compact = old.size.height < px(220.);
        div()
            .id("changed-files-page")
            .test_support()
            .role(Role::Group)
            .aria_label("Changed files review")
            .track_focus(&self.focus)
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_prepaint(move |bounds, window, cx| {
                if old != bounds {
                    let page = page.clone();
                    window.defer(cx, move |_, cx| {
                        _ = page.update(cx, |page, cx| {
                            if page.bounds.size.width != bounds.size.width {
                                page.code.remeasure();
                            }
                            page.bounds = bounds;
                            cx.notify();
                        });
                    });
                }
            })
            .on_key_down(move |event, window, cx| {
                if !focus.is_focused(window) {
                    return;
                }
                let height = keys.viewport_bounds().size.height;
                match event.keystroke.key.as_str() {
                    "pageup" => keys.scroll_by(-height),
                    "pagedown" => keys.scroll_by(height),
                    "up" => keys.scroll_by(px(-20.)),
                    "down" => keys.scroll_by(px(20.)),
                    "home" => keys.scroll_to(ListOffset::default()),
                    "end" => keys.scroll_to_end(),
                    _ => return,
                }
                window.refresh();
                cx.stop_propagation();
            })
            .when(!compact, |d| d.child(self.header(cx)))
            .child(self.toolbar(cx))
            .when_some(self.failure.as_ref(), |d, error| {
                let text = self.state.read(cx).failure_words(&self.key.machine, error);
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(6.))
                        .child(
                            TextStyle::Text13
                                .paragraph(text, colours(cx).failed, Spacing::Normal)
                                .min_w_0()
                                .flex_1()
                                .max_h(px(60.))
                                .id("review-error")
                                .overflow_y_scroll(),
                        )
                        .child(
                            Button::new("retry-diff", "Try again")
                                .small()
                                .on_click(cx.listener(|page, _, _, cx| page.refresh(cx))),
                        ),
                )
            })
            .children(self.detached_comment(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .when(!self.wide(), |d| d.flex_col())
                    .when(self.show_files && !self.visible.is_empty(), |d| {
                        d.child(self.file_list(cx))
                    })
                    .child(self.diff(cx)),
            )
    }
}
