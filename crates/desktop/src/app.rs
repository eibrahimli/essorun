//! The Mac window, its title bar and its menu actions.

use crate::{
    dialogs::{delete_session::DeleteSession, remove_job::RemoveJob},
    list, parts,
};
use essorun_blocks::{
    dialog::DialogState,
    look::{self, Assets, Surface},
};
use essorun_desktop::{
    clock::Clock,
    local::Local,
    memory::{Disk, Look, Memory, WindowPlace, Writer},
    state::{AppState, Change, Connection},
    tabs::{Axis, Place},
};
#[cfg(feature = "example")]
use essorun_desktop::{
    example::{self, Example, Scene},
    tabs::{Tab, Tabs},
};
use gpui_kit::{
    Action, AnyView, App, AppContext as _, Bounds, Context, Entity, HitboxBehavior,
    InteractiveElement, IntoElement, KeyBinding, Menu, MenuItem, MouseButton, MouseDownEvent,
    OsAction, ParentElement, Pixels, PlatformDisplay, Render, Size, Styled, Subscription, Task,
    TaskExt as _, TitlebarOptions, Window, WindowBounds, WindowOptions, actions,
    base::input::{Copy, Cut, Paste, Redo, SelectAll, Undo},
    canvas, div, point,
    prelude::FluentBuilder as _,
    px, size,
};
use std::{io, ops::Range, sync::Arc, time::Duration};

pub const WIDTH: f32 = 1440.;
pub const HEIGHT: f32 = 900.;
const MIN_WIDTH: f32 = 825.;
const MIN_HEIGHT: f32 = 500.;
const TITLE_BAR: f32 = 34.;

/// How long the edge of the window rests before the window grows back.
const REST: Duration = Duration::from_millis(400);

#[derive(Default)]
pub struct Options {
    look: Option<Look>,
    #[cfg(feature = "example")]
    example: Option<(example::Options, example::Start)>,
}

impl Options {
    #[cfg_attr(
        not(feature = "example"),
        expect(
            clippy::while_let_on_iterator,
            reason = "The example reads a value after --entries"
        )
    )]
    pub fn read(mut args: impl Iterator<Item = String>) -> Result<Option<Self>, String> {
        let mut options = Self::default();
        #[cfg(feature = "example")]
        let (mut use_example, mut example) = (false, example::Options::default());
        #[cfg(feature = "example")]
        let mut start = example::Start::Drawn;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--help" | "-h" => return Ok(None),
                "--light" => options.look = Some(Look::Light),
                "--dark" => options.look = Some(Look::Dark),
                #[cfg(feature = "example")]
                "--example" => use_example = true,
                #[cfg(feature = "example")]
                "--no-projects" | "--not-running" => {
                    let requested = if arg == "--no-projects" {
                        example::Start::NoProjects
                    } else {
                        example::Start::NotRunning
                    };
                    if start != example::Start::Drawn && start != requested {
                        return Err("Choose --no-projects or --not-running.".into());
                    }
                    start = requested;
                }
                #[cfg(feature = "example")]
                "--writing" => example.writing = true,
                #[cfg(feature = "example")]
                "--entries" => {
                    example.entries = Some(
                        args.next()
                            .and_then(|value| value.parse().ok())
                            .ok_or("--entries needs a number.")?,
                    );
                }
                _ => return Err(format!("Unknown option {arg}.")),
            }
        }
        #[cfg(feature = "example")]
        if use_example {
            options.example = Some((example, start));
        } else if start != example::Start::Drawn {
            return Err("--no-projects and --not-running need --example.".into());
        } else if example.entries.is_some() || example.writing {
            return Err("--entries and --writing need --example.".into());
        }
        Ok(Some(options))
    }

    pub fn help() -> &'static str {
        #[cfg(feature = "example")]
        {
            "essorun-desktop [--light | --dark] [--example [--entries N] [--writing] [--no-projects | --not-running]]"
        }
        #[cfg(not(feature = "example"))]
        "essorun-desktop [--light | --dark]"
    }
}

#[cfg(feature = "example")]
pub fn drawn_memory() -> Memory {
    let mut memory = Memory {
        tabs: Tabs::single(
            [Scene::Login, Scene::Translate, Scene::Styles]
                .into_iter()
                .map(|scene| Tab::Session(example::key(scene)))
                .collect(),
            0,
        ),
        ..Default::default()
    };
    memory.folded.insert("newsletter".into());
    memory
}

struct Startup {
    memory: Memory,
    writer: Option<Writer>,
    memory_problem: Option<String>,
    clock: Clock,
    connections: Vec<Connection>,
    #[cfg(feature = "example")]
    example: Option<Example>,
}

impl Startup {
    fn load(options: Options) -> io::Result<Self> {
        #[cfg(feature = "example")]
        if let Some((options_for_example, start)) = options.example {
            let clock = Clock::running(example::now(), jiff::tz::TimeZone::UTC);
            let example = Example::at_start(clock.clone(), options_for_example, start);
            let disk = std::env::var_os("HOME")
                .map(|home| {
                    let path = Disk::example_path(std::path::Path::new(&home));
                    Disk::new(match start {
                        example::Start::Drawn => path,
                        example::Start::NoProjects => path.join("No Projects"),
                        example::Start::NotRunning => path.join("Not Running"),
                    })
                })
                .ok_or_else(|| io::Error::other("Essorun could not find your home folder."));
            let defaults = if start == example::Start::Drawn {
                drawn_memory
            } else {
                Memory::default
            };
            let (mut memory, writer, memory_problem) = preferences(disk, defaults);
            if let Some(look) = options.look {
                memory.look = look;
            }
            return Ok(Self {
                memory,
                writer,
                memory_problem,
                clock,
                connections: example.connections(),
                example: Some(example),
            });
        }
        let base = essorun_client::base_folder()?;
        let daemon = Local::new(essorun_client::Line::new(base.join("private/daemon.sock")))?;
        let (mut memory, writer, memory_problem) = preferences(Disk::local(base), Memory::default);
        if let Some(look) = options.look {
            memory.look = look;
        }
        Ok(Self {
            memory,
            writer,
            memory_problem,
            clock: Clock::system(),
            connections: vec![(Local::id(), Local::NAME.into(), Arc::new(daemon))],
            #[cfg(feature = "example")]
            example: None,
        })
    }
}

pub fn run(options: Options) {
    gpui_kit::application().with_assets(Assets).run(move |cx| {
        let loading = cx
            .background_executor()
            .spawn(async move { Startup::load(options) });
        cx.spawn(async move |cx| {
            let startup = loading.await;
            cx.update(|cx| {
                let Startup {
                    memory,
                    writer,
                    memory_problem,
                    clock,
                    connections,
                    #[cfg(feature = "example")]
                    example,
                } = match startup {
                    Ok(startup) => startup,
                    Err(error) => {
                        eprintln!("Essorun could not start. {error}");
                        cx.quit();
                        return;
                    }
                };
                #[cfg(feature = "example")]
                let driver = example.map(|example| example.drive(cx.background_executor()));
                look::init(memory.look, cx);
                menus(cx);
                let options = window_options(&memory, cx);
                let state = cx.new(|cx| AppState::new(clock, memory, writer, connections, cx));
                state.update(cx, |state, cx| state.set_unsaved(memory_problem, cx));
                let awake = state.clone();
                cx.on_system_wake(move |cx| awake.update(cx, |state, cx| state.wake(cx)))
                    .detach();
                let save = state.clone();
                cx.on_app_quit(move |cx| {
                    #[cfg(feature = "example")]
                    let _driver = &driver;
                    save.read(cx).save_on_quit()
                })
                .detach();
                cx.on_window_closed(|cx, _| {
                    if cx.windows().is_empty() {
                        cx.quit();
                    }
                })
                .detach();
                cx.activate(true);
                gpui_kit::open_window(options, cx, move |window, cx| {
                    let view = content(state, window, cx);
                    cx.new(|cx| Surface::new(view, window, cx))
                })
                .detach_and_log_err(cx);
            });
        })
        .detach();
    });
}

fn preferences(
    disk: io::Result<Disk>,
    defaults: fn() -> Memory,
) -> (Memory, Option<Writer>, Option<String>) {
    let (disk, memory) = match disk.and_then(|disk| disk.read().map(|saved| (disk, saved))) {
        Ok((disk, saved)) => (disk, saved.unwrap_or_else(defaults)),
        Err(error) => return (defaults(), None, Some(error.to_string())),
    };
    match Writer::start(disk) {
        Ok(writer) => (memory, Some(writer), None),
        Err(error) => (memory, None, Some(error.to_string())),
    }
}

/// The smallest window in which each part keeps its smallest size.
fn smallest(memory: &Memory) -> Size<Pixels> {
    let (width, height) = memory.tabs.tree.minimum();
    let list = if memory.show_list { list::WIDTH } else { 0. };
    size(
        px((width + list).max(MIN_WIDTH)),
        px(height.max(MIN_HEIGHT)),
    )
}

fn screen_name(screen: &dyn PlatformDisplay) -> Option<String> {
    Some(screen.uuid().ok()?.to_string())
}

/// Whether enough of the title bar is on the screen to take hold of it.
fn reachable(window: Bounds<Pixels>, screen: Bounds<Pixels>) -> bool {
    let bar = Bounds::new(window.origin, size(window.size.width, px(TITLE_BAR)));
    let shown = bar.intersect(&screen).size;
    shown.width >= px(100.) && shown.height >= px(TITLE_BAR / 2.)
}

fn window_options(memory: &Memory, cx: &App) -> WindowOptions {
    let place = memory.window.as_ref().filter(|place| {
        [place.x, place.y, place.width, place.height]
            .into_iter()
            .all(f32::is_finite)
    });
    let extent = place
        .map_or(size(px(WIDTH), px(HEIGHT)), |place| {
            size(px(place.width), px(place.height))
        })
        .max(&smallest(memory));
    let found = place
        .filter(|place| place.screen.is_some())
        .and_then(|place| {
            let bounds = Bounds::new(point(px(place.x), px(place.y)), extent);
            cx.displays()
                .into_iter()
                .find(|screen| screen_name(&**screen) == place.screen)
                .filter(|screen| reachable(bounds, screen.visible_bounds()))
                .map(|screen| (WindowBounds::Windowed(bounds), screen.id()))
        });
    let (window_bounds, display_id) = found.map_or_else(
        || {
            let extent = cx
                .primary_display()
                .map_or(extent, |screen| extent.min(&screen.visible_bounds().size));
            (WindowBounds::centered(None, extent, cx), None)
        },
        |(bounds, screen)| (bounds, Some(screen)),
    );
    WindowOptions {
        window_bounds: Some(window_bounds),
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some("Essorun".into()),
            appears_transparent: true,
            // Their middle is the middle of the row of tabs.
            traffic_light_position: Some(point(px(TRAFFIC_LIGHTS.start), px(10.))),
        }),
        app_owns_titlebar_drag: true,
        window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
        ..WindowOptions::default()
    }
}

/// Where the three buttons of the window begin and end. macOS 26 made them 14 points large.
pub const TRAFFIC_LIGHTS: Range<f32> = 14. ..74.;

pub fn titlebar_space() -> impl IntoElement + Styled {
    canvas(
        |bounds, window, _| {
            (bounds.top() == px(0.)).then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal))
        },
        |_, hitbox, window, _| {
            let Some(hitbox) = hitbox else { return };
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase.bubble()
                    && event.button == MouseButton::Left
                    && hitbox.is_hovered_at(event.position, window)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    if !cfg!(test) {
                        if event.click_count == 2 {
                            window.titlebar_double_click();
                        } else {
                            window.start_window_move();
                        }
                    }
                }
            });
        },
    )
}

pub fn content(state: Entity<AppState>, window: &mut Window, cx: &mut App) -> AnyView {
    cx.new(|cx| Desktop::new(state, window, cx)).into()
}

struct Desktop {
    state: Entity<AppState>,
    list: Entity<list::List>,
    parts: Entity<parts::Parts>,
    delete: Entity<DeleteSession>,
    remove_job: Entity<RemoveJob>,
    empty: bool,
    resting: Option<Task<()>>,
    _updates: Subscription,
    _bounds: Subscription,
}

impl Desktop {
    fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| list::List::new(state.clone(), cx));
        let parts = cx.new(|cx| parts::Parts::new(state.clone(), cx));
        let delete = cx.new(|cx| DeleteSession::new(state.clone(), window, cx));
        let remove_job = cx.new(|cx| RemoveJob::new(state.clone(), window, cx));
        let empty = parts::empty::page(state.read(cx)).is_some();
        let updates = cx.subscribe_in(&state, window, |desktop, state, change, window, cx| {
            if matches!(change, Change::Layout) {
                desktop.make_room(window, cx);
                cx.notify();
            } else if matches!(change, Change::Saving) {
                cx.notify();
            } else if matches!(change, Change::Catalogue) {
                let empty = parts::empty::page(state.read(cx)).is_some();
                if empty != desktop.empty {
                    desktop.empty = empty;
                    cx.notify();
                }
            }
        });
        let bounds = cx.observe_window_bounds(window, |desktop, window, cx| {
            if let WindowBounds::Windowed(bounds) = window.window_bounds() {
                let screen = window.display(cx).and_then(|screen| screen_name(&*screen));
                desktop.state.update(cx, |state, _| {
                    state.set_window_place(WindowPlace {
                        screen,
                        x: f32::from(bounds.origin.x),
                        y: f32::from(bounds.origin.y),
                        width: f32::from(bounds.size.width),
                        height: f32::from(bounds.size.height),
                    })
                });
            }
            desktop.resting = Some(cx.spawn_in(window, async move |desktop, cx| {
                cx.background_executor().timer(REST).await;
                let _ = desktop.update_in(cx, |desktop, window, cx| desktop.make_room(window, cx));
            }));
            cx.notify();
        });
        Self {
            state,
            list,
            parts,
            delete,
            remove_job,
            empty,
            resting: None,
            _updates: updates,
            _bounds: bounds,
        }
    }
}

actions!(
    essorun,
    [
        Quit,
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
        Settings,
        Hide,
        HideOthers,
        Minimise,
        ToggleList,
        SplitRight,
        SplitDown,
        FocusNext,
        FocusPrevious
    ]
);

#[derive(Action, Clone, Default, PartialEq)]
#[action(namespace = essorun, no_json)]
struct ChooseTab(usize);

pub fn menus(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimise, None),
        KeyBinding::new("cmd-n", NewTab, None),
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new("cmd-,", Settings, None),
        KeyBinding::new("cmd-alt-s", ToggleList, None),
        KeyBinding::new("cmd-\\", SplitRight, None),
        KeyBinding::new("cmd-shift-\\", SplitDown, None),
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
    ]);
    cx.bind_keys(
        [
            "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
        ]
        .into_iter()
        .enumerate()
        .map(|(index, key)| KeyBinding::new(key, ChooseTab(index), None)),
    );
    cx.set_menus([
        Menu::new("Essorun").items([
            MenuItem::action("Settings…", Settings),
            MenuItem::separator(),
            MenuItem::action("Hide Essorun", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::separator(),
            MenuItem::action("Quit Essorun", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Session", NewTab),
            MenuItem::action("Close Tab", CloseTab),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Show or Hide List", ToggleList),
            MenuItem::action("Split Right", SplitRight),
            MenuItem::action("Split Down", SplitDown),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimise", Minimise),
            MenuItem::separator(),
            MenuItem::action("Next Tab", NextTab),
            MenuItem::action("Previous Tab", PreviousTab),
        ]),
    ]);
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.read(cx);
        let id = state.tabs().active;
        let part = state.tabs().active_part();
        let empty = self.empty;
        let show = state.memory().show_list;
        let unsaved = state
            .unsaved()
            .filter(|_| !show)
            .map(list::unsent::saving_notice);
        let asking = DialogState::is_open_in(window, cx);
        div()
            .id("desktop")
            .tab_group()
            .size_full()
            .flex()
            .overflow_hidden()
            .when(!asking, |view| {
                view.when(!empty, |view| {
                    view.on_action(cx.listener(|app, _: &NewTab, _, cx| {
                        app.state.update(cx, |state, cx| {
                            if parts::empty::page(state).is_none() {
                                state.new_tab(Place::Current, cx);
                            }
                        });
                    }))
                })
                .when(!empty || parts::empty::settings_visible(state), |view| {
                    view.on_action(cx.listener(|app, _: &CloseTab, _, cx| {
                        app.state.update(cx, |state, cx| {
                            let part = state.tabs().active_part();
                            if parts::empty::page(state).is_none()
                                || parts::empty::settings_visible(state)
                            {
                                state.close_tab(part.id, part.selected, cx);
                            }
                        });
                    }))
                })
                .when(!empty, |view| {
                    view.on_action(cx.listener(|app, action: &ChooseTab, _, cx| {
                        app.state.update(cx, |state, cx| {
                            state.select_tab(state.tabs().active, action.0, cx)
                        })
                    }))
                })
                .when(!empty && part.tabs.len() > 1, |view| {
                    view.on_action(cx.listener(|app, _: &NextTab, _, cx| app.cycle(false, cx)))
                        .on_action(cx.listener(|app, _: &PreviousTab, _, cx| app.cycle(true, cx)))
                })
                .on_action(cx.listener(|app, _: &Settings, _, cx| {
                    app.state.update(cx, parts::empty::open_settings);
                }))
                .on_action(cx.listener(|app, _: &ToggleList, _, cx| {
                    app.state.update(cx, |state, cx| {
                        state.set_list_visible(!state.memory().show_list, cx)
                    });
                }))
                .when(
                    !empty && parts::can_split(state, id, Axis::Right, window),
                    |view| {
                        view.on_action(cx.listener(|app, _: &SplitRight, window, cx| {
                            app.split(Axis::Right, window, cx)
                        }))
                    },
                )
                .when(
                    !empty && parts::can_split(state, id, Axis::Down, window),
                    |view| {
                        view.on_action(cx.listener(|app, _: &SplitDown, window, cx| {
                            app.split(Axis::Down, window, cx)
                        }))
                    },
                )
            })
            .on_action(|_: &Minimise, window, _| window.minimize_window())
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .when(show, |view| view.child(self.list.clone()))
            .child(
                div()
                    .size_full()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(self.parts.clone()))
                    .children(unsaved),
            )
            .child(self.delete.clone())
            .child(self.remove_job.clone())
    }
}

impl Desktop {
    /// Makes a window larger that is too small for its parts, as far as the screen allows.
    fn make_room(&self, window: &mut Window, cx: &App) {
        if window.is_fullscreen() {
            return;
        }
        let needed = smallest(self.state.read(cx).memory());
        let needed = window
            .display(cx)
            .map_or(needed, |screen| needed.min(&screen.visible_bounds().size));
        let now = window.viewport_size();
        let next = now.max(&needed);
        if next != now {
            window.resize(next);
        }
    }

    fn cycle(&self, backwards: bool, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let part = state.tabs().active_part();
            let delta = if backwards { part.tabs.len() - 1 } else { 1 };
            state.select_tab(part.id, (part.selected + delta) % part.tabs.len(), cx);
        });
    }

    fn split(&self, axis: Axis, window: &Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            parts::split_part(state, state.tabs().active, axis, window, cx)
        });
    }
}

#[cfg(all(test, feature = "example"))]
mod tests {
    use super::*;
    use crate::testing::DesktopTest;
    use essorun_blocks::look::Theme;
    use essorun_desktop::example::Scene;
    use gpui_kit::test::TestWindowExt as _;

    #[test]
    fn empty_example_modes_require_the_example_and_exclude_each_other() {
        let read = |args: &str| Options::read(args.split_whitespace().map(str::to_owned));
        for (arg, expected) in [
            ("--no-projects", example::Start::NoProjects),
            ("--not-running", example::Start::NotRunning),
        ] {
            assert!(read(arg).is_err());
            let options = read(&format!("--example {arg}")).unwrap().unwrap();
            assert_eq!(options.example.unwrap().1, expected);
        }
        assert!(read("--example --not-running --no-projects").is_err());
    }

    #[test]
    fn opens_where_it_was_only_when_its_title_bar_is_on_that_screen() {
        let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, drawn_memory(), false);
        app.hidden.update(|_, cx| {
            let screen = screen_name(&*cx.displays()[0]);
            let options = |x, y, screen| {
                let mut memory = drawn_memory();
                memory.window = Some(WindowPlace {
                    screen,
                    x,
                    y,
                    width: 1000.,
                    height: 700.,
                });
                window_options(&memory, cx)
            };
            let extent = size(px(1000.), px(700.));
            let centred = WindowBounds::centered(None, extent, cx);
            let near = options(1700., 40., screen.clone());
            assert_eq!(
                near.window_bounds,
                Some(WindowBounds::Windowed(Bounds::new(
                    point(px(1700.), px(40.)),
                    extent
                )))
            );
            assert_eq!(near.display_id, Some(cx.displays()[0].id()));
            for (x, y, screen) in [
                (1900., 40., screen.clone()),
                (100., -40., screen.clone()),
                (100., 1075., screen),
                (100., 40., Some("a screen that is gone".into())),
            ] {
                assert_eq!(options(x, y, screen).window_bounds, Some(centred));
            }
        });
    }

    #[test]
    fn a_window_too_small_for_its_parts_grows_back_when_its_edge_rests() {
        let mut memory = drawn_memory();
        memory.tabs = Tabs::single(vec![Tab::Look], 0);
        for scene in [Scene::Login, Scene::Translate] {
            let part = memory.tabs.active;
            memory.tabs.open(
                Tab::Session(example::key(scene)),
                Place::Split(part, Axis::Right),
            );
        }
        let mut app = DesktopTest::open(Theme::Dark, WIDTH, HEIGHT, memory, false);
        app.hidden.update(|window, cx| {
            window.render_frame(cx);
            window.resize(size(px(825.), px(600.)));
            window.bounds_changed(cx);
            assert_eq!(window.bounds().size.width, px(825.));
        });
        app.hidden.cx.advance_clock(REST / 2);
        app.hidden.update(|window, _| {
            assert_eq!(window.bounds().size.width, px(825.));
        });
        app.hidden.cx.advance_clock(REST / 2);
        app.hidden.update(|window, _| {
            assert_eq!(window.bounds().size, size(px(1106.), px(600.)));
        });
    }
}
