//! The gallery window. Add examples in the file for their group.

use super::{
    buttons, cards, controls,
    drawings::{Drawing, Drawings, Picture},
    list_on_the_left, look as samples, menus_and_windows, message_boxes, rows_of_a_page,
    status_marks, tabs,
};
use essorun_blocks::{
    button::Button,
    look::{self, Assets, Surface, TextStyle, Theme, colours},
};
use gpui_kit::{
    self as gpui, AnyElement, AnyView, App, AppContext as _, Bounds, Context, Div,
    InteractiveElement, IntoElement, KeyBinding, Menu, MenuItem, ObjectFit, ParentElement, Render,
    ScrollHandle, Stateful, StatefulInteractiveElement, Styled, StyledImage as _, TaskExt as _,
    Window, WindowBounds, WindowOptions, actions, div, img, prelude::FluentBuilder as _, px, size,
};
use std::{path::PathBuf, process::ExitCode};

type Build = dyn Fn(&mut Window, &mut App) -> AnyElement;

/// Add one of these to the group's `examples` function. Use `view` for a block
/// with its own state. The group builds that view once, when the gallery opens.
pub struct Example {
    name: &'static str,
    drawing: Option<Drawing>,
    build: Box<Build>,
}

impl Example {
    pub fn new<E: IntoElement>(
        name: &'static str,
        drawing: impl Into<Option<Drawing>>,
        build: impl Fn(&mut Window, &mut App) -> E + 'static,
    ) -> Self {
        Self {
            name,
            drawing: drawing.into(),
            build: Box::new(move |window, cx| build(window, cx).into_any_element()),
        }
    }

    pub fn view(
        name: &'static str,
        drawing: impl Into<Option<Drawing>>,
        view: impl Into<AnyView>,
    ) -> Self {
        let view = view.into();
        Self::new(name, drawing, move |_, _| view.clone())
    }
}

#[derive(Clone, Copy)]
struct Group {
    name: &'static str,
    examples: fn(&mut Window, &mut App) -> Vec<Example>,
}

const GROUPS: [Group; 10] = [
    Group {
        name: "Look",
        examples: samples::examples,
    },
    Group {
        name: "Buttons",
        examples: buttons::examples,
    },
    Group {
        name: "Status marks",
        examples: status_marks::examples,
    },
    Group {
        name: "Controls",
        examples: controls::examples,
    },
    Group {
        name: "List on the left",
        examples: list_on_the_left::examples,
    },
    Group {
        name: "Rows of a page",
        examples: rows_of_a_page::examples,
    },
    Group {
        name: "Menus and windows",
        examples: menus_and_windows::examples,
    },
    Group {
        name: "Message boxes",
        examples: message_boxes::examples,
    },
    Group {
        name: "Cards",
        examples: cards::examples,
    },
    Group {
        name: "Tabs",
        examples: tabs::examples,
    },
];

#[derive(Default)]
struct Options {
    theme: Theme,
    group: Option<Group>,
    drawings: Option<PathBuf>,
}

impl Options {
    fn read(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut options = Self::default();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--light" => options.theme = Theme::Light,
                "--drawings" => {
                    options.drawings = Some(args.next().ok_or("--drawings needs a folder")?.into())
                }
                "--group" => {
                    let name = args.next().ok_or("--group needs a name")?;
                    options.group = Some(
                        GROUPS
                            .into_iter()
                            .find(|group| group.name.eq_ignore_ascii_case(&name))
                            .ok_or_else(|| format!("Unknown group {name:?}"))?,
                    );
                }
                _ => return Err(format!("Unknown option {arg:?}")),
            }
        }
        Ok(options)
    }
}

struct Sample {
    example: Example,
    pictures: [Option<Picture>; 2],
}

struct Gallery {
    groups: Vec<(Group, Vec<Sample>)>,
    drawings: bool,
    scroll: ScrollHandle,
}

impl Gallery {
    fn new(options: &Options, window: &mut Window, cx: &mut App) -> Self {
        let groups = options.group.as_slice();
        let groups = if groups.is_empty() {
            &GROUPS[..]
        } else {
            groups
        };
        let mut drawings = Drawings::default();
        let groups = groups
            .iter()
            .map(|group| {
                let samples = (group.examples)(window, cx)
                    .into_iter()
                    .map(|example| {
                        let pictures = ["dark", "light"].map(|theme| {
                            drawings.load(options.drawings.as_deref()?, theme, example.drawing?, cx)
                        });
                        Sample { example, pictures }
                    })
                    .collect();
                (*group, samples)
            })
            .collect();
        Self {
            groups,
            drawings: options.drawings.is_some(),
            scroll: ScrollHandle::new(),
        }
    }

    fn sample(
        &self,
        index: usize,
        sample: &Sample,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let c = colours(cx);
        let reference = &sample.pictures[usize::from(c.theme == Theme::Light)];
        let block = div().flex_none().child((sample.example.build)(window, cx));
        let row = div().flex().items_start().gap(px(16.));
        let row = match reference {
            Some(picture) => row
                .child(block.w(px(picture.width)).min_h(px(picture.height)))
                .child(
                    img(picture.image.clone())
                        .w(px(picture.width))
                        .h(px(picture.height))
                        .flex_none()
                        .object_fit(ObjectFit::Fill),
                ),
            None => row
                .child(block)
                .when(self.drawings && sample.example.drawing.is_some(), |row| {
                    row.child(TextStyle::Text12.line("Drawing unavailable", c.text_faint))
                }),
        };
        div()
            .id(index)
            .flex()
            .flex_col()
            .items_start()
            .gap(px(6.))
            .child(TextStyle::Text12.line(sample.example.name, c.text_quiet))
            .child(row)
    }
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let (other, label) = match c.theme {
            Theme::Dark => (Theme::Light, "Use light"),
            Theme::Light => (Theme::Dark, "Use dark"),
        };
        let groups = self
            .groups
            .iter()
            .map(|(group, samples)| {
                div()
                    .id(group.name)
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(14.))
                    .child(TextStyle::Heading16.line(group.name, c.text))
                    .children(
                        samples
                            .iter()
                            .enumerate()
                            .map(|(index, sample)| self.sample(index, sample, window, cx)),
                    )
            })
            .collect::<Vec<_>>();
        div()
            .id("gallery")
            .tab_group()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(px(20.))
                    .h(px(48.))
                    .border_b_1()
                    .border_color(c.line)
                    .child(TextStyle::Title20.line("Blocks", c.text))
                    .child(
                        Button::new("theme", label)
                            .on_click(move |_, _, cx| look::set_theme(other, cx)),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("scroll")
                            .size_full()
                            .flex()
                            .items_start()
                            .overflow_scroll()
                            .track_scroll(&self.scroll)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_none()
                                    .min_w_full()
                                    .items_start()
                                    .gap(px(28.))
                                    .p(px(20.))
                                    .children(groups),
                            ),
                    )
                    .child(gpui::base::Scrollbar::vertical(&self.scroll))
                    .child(gpui::base::Scrollbar::horizontal(&self.scroll)),
            )
    }
}

actions!(gallery, [Quit, Close]);

pub fn run() -> ExitCode {
    let options = match Options::read(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}\nUsage: gallery [--light] [--group <name>] [--drawings <folder>]");
            return ExitCode::FAILURE;
        }
    };
    gpui::application().with_assets(Assets).run(move |cx| {
        look::init(options.theme, cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Close, cx| {
            if let Some(window) = cx.active_window() {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        });
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", Close, None),
        ]);
        cx.set_menus([
            Menu::new("Blocks").items([MenuItem::action("Quit Blocks", Quit)]),
            Menu::new("File").items([MenuItem::action("Close Window", Close)]),
        ]);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
        let window = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1100.), px(760.)),
                cx,
            ))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Essorun Blocks".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        gpui::open_window(window, cx, move |window, cx| {
            let gallery = cx.new(|cx| Gallery::new(&options, window, cx));
            cx.new(|cx| Surface::new(gallery.into(), window, cx))
        })
        .detach_and_log_err(cx);
    });
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_blocks::testing::Hidden;
    use gpui_kit::{
        Entity, Pixels, Size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    fn test_view(
        options: &Options,
        window: &mut Window,
        cx: &mut App,
        gallery: &mut Option<Entity<Gallery>>,
    ) -> AnyView {
        cx.set_reduce_motion(true);
        let view = cx.new(|cx| Gallery::new(options, window, cx));
        *gallery = Some(view.clone());
        view.into()
    }

    fn measure(options: &Options) -> (Size<Pixels>, Hidden) {
        let mut gallery = None;
        let mut hidden = Hidden::layout(options.theme, 960., 140., |window, cx| {
            test_view(options, window, cx, &mut gallery)
        });
        let gallery = gallery.unwrap();
        let required = hidden.update(|window, cx| {
            window.render_frame(cx);
            let gallery = gallery.read(cx);
            if options.drawings.is_some() {
                for sample in gallery.groups.iter().flat_map(|(_, samples)| samples) {
                    if sample.example.drawing.is_some() {
                        assert!(
                            sample.pictures.iter().all(Option::is_some),
                            "missing drawing for {}",
                            sample.example.name
                        );
                    }
                }
            }
            let scroll = &gallery.scroll;
            let viewport = window.viewport_size();
            size(
                viewport.width + scroll.max_offset().x,
                scroll
                    .bounds_for_item(0)
                    .expect("the scroll body is laid out")
                    .bottom(),
            )
        });
        (required, hidden)
    }

    #[test]
    fn every_group_lays_out_in_both_themes() {
        let drawings = std::env::var_os("ESSORUN_DRAWINGS").map(PathBuf::from);
        for group in GROUPS {
            for theme in [Theme::Dark, Theme::Light] {
                let (size, mut hidden) = measure(&Options {
                    theme,
                    group: Some(group),
                    drawings: drawings.clone(),
                });
                assert!(size.height >= px(100.), "{}", group.name);
                hidden.update(|window, cx| {
                    let (label, other) = match theme {
                        Theme::Dark => ("Use light", Theme::Light),
                        Theme::Light => ("Use dark", Theme::Dark),
                    };
                    assert!(window.find_by_label(label).visible());
                    window.click("theme", cx);
                    assert_eq!(colours(cx).theme, other);
                });
            }
        }
    }

    #[test]
    fn wide_examples_leave_room_to_scroll_to_the_edge() {
        let group = Group {
            name: "Wide and tall",
            examples: |_, _| {
                vec![Example::new("Oversize", None, |_, _| {
                    div().w(px(1500.)).h(px(230.))
                })]
            },
        };
        let (size, _) = measure(&Options {
            group: Some(group),
            ..Default::default()
        });
        assert_eq!(size.width, px(1540.));
        assert!(size.height > px(230.) + px(48.));
    }

    mod drawn {
        use super::*;

        macro_rules! pictures {
            ($($dark:ident, $light:ident, $group:expr;)*) => {
                $(
                    #[test]
                    #[ignore = "requires Metal to capture pictures"]
                    fn $dark() {
                        draw(Theme::Dark, GROUPS[$group]);
                    }

                    #[test]
                    #[ignore = "requires Metal to capture pictures"]
                    fn $light() {
                        draw(Theme::Light, GROUPS[$group]);
                    }
                )*
            };
        }

        pictures! {
            look_dark, look_light, 0;
            buttons_dark, buttons_light, 1;
            status_marks_dark, status_marks_light, 2;
            controls_dark, controls_light, 3;
            list_on_the_left_dark, list_on_the_left_light, 4;
            rows_of_a_page_dark, rows_of_a_page_light, 5;
            menus_and_windows_dark, menus_and_windows_light, 6;
            message_boxes_dark, message_boxes_light, 7;
            cards_dark, cards_light, 8;
            tabs_dark, tabs_light, 9;
        }

        fn draw(theme: Theme, group: Group) {
            let options = Options {
                theme,
                group: Some(group),
                drawings: std::env::var_os("ESSORUN_DRAWINGS").map(PathBuf::from),
            };
            let (size, layout) = measure(&options);
            drop(layout);
            let width = f32::from(size.width).ceil();
            let height = f32::from(size.height).ceil();
            let mut hidden = Hidden::open(theme, width, height, |window, cx| {
                test_view(&options, window, cx, &mut None)
            });
            // A new question holds its answers back for a moment.
            hidden.update(|window, cx| window.render_frame(cx));
            hidden.cx.advance_clock(std::time::Duration::from_secs(1));
            let name = format!("{}-{theme:?}", group.name.replace(' ', "-")).to_lowercase();
            let picture = hidden.picture(&name);
            assert_eq!(picture.width(), 2 * width as u32);
            assert_eq!(picture.height(), 2 * height as u32);
        }
    }
}
