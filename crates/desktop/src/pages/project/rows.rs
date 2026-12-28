//! Session columns and actions shared by the project and its archive.

use super::ProjectPage;
use crate::dialogs::session_menu::{Action, session_rows};
use essorun_blocks::{
    button::Button,
    list_row::{ListRow, Symbol},
    look::{TextStyle, colours},
    menu::Menu,
    status::Status,
    table_row::TableRow,
};
use essorun_desktop::{
    daemon::Key,
    state::{AppState, Delivery, Operation, SessionRow},
};
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    Point, Role, StatefulInteractiveElement, Styled, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px, relative,
};

impl ProjectPage {
    pub(super) fn row(
        &self,
        key: &Key,
        width: Pixels,
        owner: Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let state = self.state.read(cx);
        let Some(row) = state.session(key) else {
            return div().h(px(32.)).into_any_element();
        };
        let info = &row.session.info;
        let agent = state
            .machine(&key.machine)
            .map(|machine| {
                let agent = machine
                    .status
                    .as_ref()
                    .and_then(|status| status.agents.iter().find(|agent| agent.id == info.agent))
                    .map_or(info.agent.as_str(), |agent| agent.name.as_str());
                format!("{agent} on {}", machine.name)
            })
            .unwrap_or_else(|| info.agent.clone());
        let files = operation_problem(row, state)
            .or_else(|| row.files())
            .unwrap_or_default();
        let time = row.time(state.clock());
        let symbol = super::super::mark(info.state);
        let target = self.state.clone();
        let target_key = key.clone();
        let open = move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            Action::Continue.run(&target_key, &target, cx);
        };
        let id = format!("project-table-session-{}-{}", key.machine.0, key.id);
        let menu_key = key.clone();
        let anchor = std::rc::Rc::new(std::cell::Cell::new(Point::default()));
        let keyboard_anchor = anchor.clone();

        if width < px(950.) {
            let menu_from_row = owner.clone();
            let key_from_row = key.clone();
            let c = colours(cx);
            let separate = width >= px(480.);
            let primary = ListRow::new("row", info.title.clone(), symbol)
                .when(!separate, |line| line.detail(row.short_time(state.clock())))
                .on_click(open)
                .on_context_menu(move |point, window, cx| {
                    let point = point.unwrap_or_else(|| keyboard_anchor.get());
                    menu_from_row.update(cx, |page, cx| {
                        page.open_menu(&key_from_row, point, window, cx);
                    });
                });
            return div()
                .on_children_prepainted(move |children, _, _| anchor.set(children[0].bottom_left()))
                .id(id)
                .role(Role::Group)
                .aria_label(info.title.clone())
                .aria_description([agent.as_str(), &files, &time].join(", "))
                .test_support()
                .flex()
                .items_center()
                .w(width)
                .h(px(32.))
                .gap(px(6.))
                .border_b_1()
                .border_color(c.line)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(separate, |d| d.w(relative(0.42)).flex_none())
                        .child(primary),
                )
                .when(separate, |d| {
                    d.child(detail_cell(agent, c.text_quiet, "agent"))
                        .child(detail_cell(files, c.text_quiet, "files"))
                        .child(detail_cell(time, c.text_faint, "time"))
                })
                .child(Button::new("actions", "Actions").small().on_click(
                    move |click, window, cx| {
                        let point = click.position();
                        owner.update(cx, |page, cx| page.open_menu(&menu_key, point, window, cx));
                    },
                ))
                .into_any_element();
        }

        let mark = match symbol {
            Symbol::Mark(status, name) => Status::new("status", name, status),
            Symbol::Icon(..) => unreachable!(),
        };
        let archive = Action::archive(info.archived);
        let actions = [Action::Continue, archive, Action::Delete]
            .into_iter()
            .filter(|action| !info.archived || !matches!(action, Action::Continue))
            .map(|action| {
                let key = key.clone();
                let target = self.state.clone();
                Button::new(button_id(action), action.label())
                    .small()
                    .disabled(!action.enabled(row, state))
                    .on_click(move |_, _, cx| action.run(&key, &target, cx))
            });
        let owner_from_key = owner.clone();
        let from_key = key.clone();
        div()
            .on_children_prepainted(move |children, _, _| anchor.set(children[0].bottom_left()))
            .id(format!("menu-for-{id}"))
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                owner.update(cx, |page, cx| {
                    page.open_menu(&menu_key, event.position, window, cx)
                });
                cx.stop_propagation();
            })
            .on_key_down(move |event, window, cx| {
                let key = &event.keystroke;
                if key.key == "menu" || (key.modifiers.shift && key.key == "f10") {
                    owner_from_key.update(cx, |page, cx| {
                        page.open_menu(&from_key, keyboard_anchor.get(), window, cx)
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .child(
                TableRow::new(id, width, [info.title.clone(), agent, files, time])
                    .mark(mark)
                    .actions(actions)
                    .on_click(open),
            )
            .into_any_element()
    }

    fn open_menu(
        &mut self,
        key: &Key,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        self.menu_key = Some(key.clone());
        self.menu
            .update(cx, |menu, cx| menu.open_at(point, window, cx));
        cx.notify();
    }

    pub(super) fn session_menu(&self, cx: &App) -> Option<impl IntoElement> {
        let key = self.menu_key.as_ref()?;
        let menu = Menu::new("project-session-menu", "Session actions", px(184.));
        Some(session_rows(menu, key, &self.state, cx).overlay(&self.menu))
    }
}

fn button_id(action: Action) -> &'static str {
    match action {
        Action::Continue => "project-continue",
        Action::Archive => "project-archive-session",
        Action::Restore => "project-restore",
        Action::Delete => "project-delete",
    }
}

fn operation_problem(row: &SessionRow, state: &AppState) -> Option<String> {
    let key = row.key.clone();
    let (operation, label) = if row.session.info.archived {
        (Operation::Restore(key), "Could not bring back")
    } else {
        (Operation::Archive(key), "Could not archive")
    };
    match state.operation(&operation) {
        Some(Delivery::NotSent(failure)) => Some(format!(
            "{label}. {}",
            state.failure_words(&row.key.machine, failure)
        )),
        _ => None,
    }
}

fn detail_cell(text: String, colour: gpui_kit::Rgba, id: &'static str) -> impl IntoElement {
    TextStyle::Text12
        .line(text.clone(), colour)
        .id(id)
        .role(Role::Label)
        .aria_label(text)
        .flex_1()
}
