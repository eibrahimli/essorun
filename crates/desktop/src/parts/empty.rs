//! What to show before this Mac answers or before there is a project.

use super::{Parts, TAB_HEIGHT};
use crate::{app::titlebar_space, pages::PageView};
use essorun_blocks::{
    button::Button,
    command_box::{CommandBox, Kind},
    dialog::DialogState,
    icon_button::IconButton,
    look::{Icon, Logo, TextStyle, colours, text::Spacing},
};
use essorun_desktop::{
    daemon::Failure,
    local::Local,
    state::{AppState, Machine},
    tabs::{Place, Tab},
};
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Role, ScrollHandle, StatefulInteractiveElement, Styled, TestSupportExt as _,
    Window, div, prelude::FluentBuilder as _, px,
};

pub(crate) const ADD_PROJECT: &str = "essorun project add .";
const INSTALL: &str = "essorun daemon install";

pub(crate) enum Empty<'a> {
    Mac(&'a Machine, &'a Failure),
    Projects,
}

/// Finds the page that can temporarily take the place of the tabs.
pub(crate) fn page(state: &AppState) -> Option<Empty<'_>> {
    match state.machines() {
        [mac] if mac.is_this_mac() && mac.status.is_none() => {
            mac.failure.as_ref().map(|failure| Empty::Mac(mac, failure))
        }
        machines
            if !machines.is_empty()
                && machines
                    .iter()
                    .all(|machine| machine.status.is_some() && machine.projects.is_empty()) =>
        {
            Some(Empty::Projects)
        }
        _ => None,
    }
}

/// Whether settings are visible in place of a startup page.
pub(crate) fn settings_visible(state: &AppState) -> bool {
    state.tabs().active_part().active() == &Tab::Look
        && (state.settings_opened() || matches!(page(state), Some(Empty::Projects)))
}

/// Opens Look beside the selected tab so closing it returns to that tab.
pub(crate) fn open_settings(state: &mut AppState, cx: &mut Context<AppState>) {
    let active = state.tabs().active_part();
    let place = if page(state).is_some() {
        Place::At(active.id, active.selected)
    } else {
        Place::Current
    };
    state.open_settings(place, cx);
}

struct Words {
    title: &'static str,
    intro: String,
    detail: Option<&'static str>,
    note: Option<&'static str>,
}

impl Words {
    fn for_page(page: &Empty<'_>, state: &AppState) -> Self {
        match page {
            Empty::Projects => Self {
                title: "Add your first project",
                intro: format!(
                    "Open the project’s folder on {}, and run this command there:",
                    destinations(state.machines())
                ),
                detail: Some("The project then appears on the left, and you can start a session."),
                note: Some("It must be a Git project with at least one commit."),
            },
            Empty::Mac(_, failure) => match failure {
                Failure::Offline => Self {
                    title: "Essorun is not running on this Mac",
                    intro: "Open a terminal and run this command:".into(),
                    detail: Some(
                        "It starts Essorun in the background, now and each time this Mac starts.",
                    ),
                    note: state
                        .unsaved()
                        .is_none()
                        .then_some("Your sessions and texts are kept."),
                },
                failure if Local::is_older(failure) => Self {
                    title: "Essorun needs an update",
                    intro: failure.to_string(),
                    detail: Some("Run the command again with the new version of Essorun."),
                    note: None,
                },
                failure => Self {
                    title: "Could not connect to Essorun",
                    intro: failure.to_string(),
                    detail: None,
                    note: None,
                },
            },
        }
    }
}

fn destinations(machines: &[Machine]) -> String {
    let names: Vec<_> = machines.iter().map(|one| one.name.as_str()).collect();
    format!("your {}", names.join(" or "))
}

pub(super) struct EmptyPages {
    install: Entity<CommandBox>,
    add: Entity<CommandBox>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    manual_try: bool,
}

impl EmptyPages {
    pub(super) fn new(cx: &mut Context<Parts>) -> Self {
        let command = |cx: &mut Context<Parts>, id, text| {
            cx.new(|_| CommandBox::new(id, text, "Copy command", "Command copied", Kind::Large))
        };
        Self {
            install: command(cx, "install-daemon", INSTALL),
            add: command(cx, "add-first-project", ADD_PROJECT),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            manual_try: false,
        }
    }

    pub(super) fn update(&mut self, state: &AppState) {
        if !matches!(page(state), Some(Empty::Mac(mac, _)) if mac.asking) {
            self.manual_try = false;
        }
    }
}

impl Parts {
    pub(super) fn without_tabs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let state = self.state.read(cx);
        let empty = page(state)?;
        let words = Words::for_page(&empty, state);
        let part = state.tabs().active_part();
        let settings = settings_visible(state).then_some((part.id, part.selected));
        let show_list = state.memory().show_list;
        let c = colours(cx);
        let command = match empty {
            Empty::Mac(_, failure) if *failure == Failure::Offline || Local::is_older(failure) => {
                Some(self.empty.install.clone())
            }
            Empty::Projects => Some(self.empty.add.clone()),
            _ => None,
        };
        let retry = match empty {
            Empty::Mac(mac, _) => Some(mac.id.clone()),
            _ => None,
        };
        let try_label = if self.empty.manual_try {
            "Trying again…"
        } else {
            "Try again"
        };
        let story = div()
            .id("empty-page")
            .test_support()
            .role(Role::Group)
            .aria_label(words.title)
            .w_full()
            .max_w(px(480.))
            .child(
                div()
                    .id("empty-logo")
                    .test_support()
                    .w(px(64.))
                    .mb(px(17.))
                    .child(Logo::Quiet.draw(cx)),
            )
            .child(
                TextStyle::Title20
                    .line(words.title, c.text)
                    .id("empty-title")
                    .test_support()
                    .role(Role::Heading)
                    .aria_label(words.title),
            )
            .child(
                TextStyle::Text13
                    .paragraph(words.intro.clone(), c.text_quiet, Spacing::Normal)
                    .mt(px(7.))
                    .id("empty-intro")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(words.intro),
            )
            .children(command.map(|box_| div().mt(px(14.)).child(box_)))
            .children(words.detail.map(|detail| {
                TextStyle::Text13
                    .paragraph(detail, c.text_quiet, Spacing::Normal)
                    .mt(px(15.))
            }))
            .children(words.note.map(|note| {
                TextStyle::Text12
                    .paragraph(note, c.text_faint, Spacing::Normal)
                    .mt(px(6.))
            }))
            .children(retry.map(|id| {
                div().mt(px(20.)).flex().child(
                    Button::new("try-again", try_label)
                        .main()
                        .min_width(px(86.))
                        .disabled(self.empty.manual_try)
                        .on_click(cx.listener(move |parts, _, _, cx| {
                            parts.empty.manual_try = true;
                            parts.state.update(cx, |state, cx| state.try_again(&id, cx));
                            cx.notify();
                        })),
                )
            }));

        let top = div()
            .flex()
            .items_center()
            .h(px(TAB_HEIGHT))
            .flex_none()
            .border_b_1()
            .border_color(c.line)
            .bg(c.list_background)
            .when(!show_list, |top| {
                top.child(titlebar_space().w(px(88.)).h_full()).child(
                    IconButton::new("show-list", "Show list", Icon::List).on_click(cx.listener(
                        |parts, _, _, cx| {
                            parts
                                .state
                                .update(cx, |state, cx| state.set_list_visible(true, cx));
                        },
                    )),
                )
            })
            .child(titlebar_space().flex_1().h_full())
            .children(settings.map(|(part, index)| {
                div().pr(px(11.)).child(
                    IconButton::new("close-empty-settings", "Close settings", Icon::Close)
                        .on_click(cx.listener(move |parts, _, _, cx| {
                            parts
                                .state
                                .update(cx, |state, cx| state.close_tab(part, index, cx));
                        })),
                )
            }));
        let content = if let Some((part, _)) = settings {
            let selected = (part, Tab::Look);
            let moved = self.focused.as_ref() != Some(&selected);
            let look = self
                .pages
                .entry(Tab::Look)
                .or_insert_with(|| PageView::from_tab(self.state.clone(), &Tab::Look, window, cx));
            if moved {
                let focus = look.focus.clone();
                window.defer(cx, move |window, cx| focus.focus(window, cx));
                self.focused = Some(selected);
            }
            look.view.clone().into_any_element()
        } else {
            let switched = self.focused.take().is_some();
            if switched || window.focused(cx).is_none() {
                let focus = self.empty.focus.clone();
                window.defer(cx, move |window, cx| {
                    if !DialogState::is_open_in(window, cx) {
                        focus.focus(window, cx);
                    }
                });
            }
            let top = (window.viewport_size().height - px(TAB_HEIGHT)) * (234. / 866.);
            div()
                .id("empty-scroll")
                .size_full()
                .min_h_0()
                .overflow_y_scroll()
                .track_focus(&self.empty.focus)
                .track_scroll(&self.empty.scroll)
                .on_key_down(cx.listener(|parts, event: &KeyDownEvent, window, cx| {
                    if !event.keystroke.modifiers.modified()
                        && scroll_by_key(&parts.empty.scroll, &event.keystroke.key)
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .px(px(24.))
                        .pt(top.round())
                        .pb(px(24.))
                        .child(story),
                )
                .into_any_element()
        };
        Some(
            div()
                .flex()
                .flex_col()
                .size_full()
                .bg(c.background)
                .child(top)
                .child(div().flex_1().min_h_0().min_w_0().child(content)),
        )
    }
}

/// Moves a read-only page when a scroll key is pressed.
pub(crate) fn scroll_by_key(scroll: &ScrollHandle, key: &str) -> bool {
    let mut offset = scroll.offset();
    let step = (scroll.bounds().size.height - px(32.)).max(px(32.));
    let end = -scroll.max_offset().y;
    offset.y = match key {
        "up" => offset.y + px(32.),
        "down" => offset.y - px(32.),
        "pageup" => offset.y + step,
        "pagedown" => offset.y - step,
        "home" => px(0.),
        "end" => end,
        _ => return false,
    }
    .clamp(end, px(0.));
    scroll.set_offset(offset);
    true
}
