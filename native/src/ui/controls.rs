//! The controls of the panel, drawn from [`Style`]: buttons, the mode switch, pop-up buttons, text
//! fields, links, a back button and cards.
//!
//! There is one main button in view, in ink. The rest are plain, with a hairline edge. Each is named
//! to assistive technology by its role and its words, and a press by the keyboard or by a screen
//! reader presses it as a click does.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{ObservedElement, TestSupportExt};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, IconName, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, ClickEvent, Div, ElementId, Entity, FocusHandle, FontWeight, Hsla, Pixels, Role, SharedString,
    Stateful, StyleRefinement, Toggled, Window, canvas, div, px,
};

use crate::ui::theme::{Platform, Style};

/// What a click does.
pub type Listener = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Where a control was drawn, kept as it is drawn, for a menu that opens over it.
pub type Area = Rc<Cell<Option<Bounds<Pixels>>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plain,
    /// The one main action in view: ink, and Return.
    Default,
    /// Something that is on and can be stopped, as the microphone: red.
    Live,
}

/// A mark of this size, in this colour.
pub fn mark(name: IconName, size: f32, color: Hsla) -> AnyElement {
    Icon::new(name).size(px(size)).flex_shrink_0().text_color(color).into_any_element()
}

/// The ring around what has the keyboard, a little off the control.
fn ring(s: Style) -> impl FnOnce(StyleRefinement) -> StyleRefinement {
    move |style| {
        style.shadow(vec![
            BoxShadow::new(px(0.), px(0.), s.c.window).spread_radius(px(2.)),
            BoxShadow::new(px(0.), px(0.), s.c.focus).spread_radius(px(2. + s.m.ring)),
        ])
    }
}

/// Takes the keyboard by Tab where the system's controls do, with the ring when it has it.
fn focusable(element: Control, focus: Option<&FocusHandle>, s: Style) -> Control {
    match focus {
        Some(handle) if s.keyboard => element.track_focus(&handle.clone().tab_stop(true)).focus_visible(ring(s)),
        _ => element,
    }
}

/// A control as the panel builds it. Tests built with the kit's test support find it by its id, and
/// read its role, name and place; in the app it is the plain element.
pub type Control = ObservedElement<Stateful<Div>>;

/// The plate every button and pop-up button sits on.
fn plate(id: ElementId, s: Style) -> Control {
    div()
        .id(id)
        .test_support()
        .h(px(s.m.control))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(s.m.radius))
        .text_size(px(s.m.body))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
}

/// The fill, the fill under the pointer, the fill when pressed, the words and the edge of a button.
fn paint(kind: Kind, s: Style) -> (Hsla, Hsla, Hsla, Hsla, Hsla) {
    let c = s.c;
    match kind {
        Kind::Plain => (c.control, c.control_hover, c.control_pressed, c.label, c.control_edge),
        Kind::Default => (c.ink, c.ink_hover, c.ink.opacity(0.85), c.on_ink, c.ink),
        Kind::Live => (c.danger, c.danger.opacity(0.9), c.danger.opacity(0.8), Hsla::white(), c.danger),
    }
}

/// Fills a plate as a button of `kind`. A disabled one is drawn faint and takes no press.
fn filled(button: Control, kind: Kind, enabled: bool, s: Style, focus: Option<&FocusHandle>) -> Control {
    let (fill, hover, pressed, text, edge) = paint(kind, s);
    let button = button.border_1();
    if !enabled {
        return match kind {
            Kind::Plain => button.bg(fill).border_color(edge).text_color(text).opacity(0.45),
            _ => button.bg(fill).border_color(edge).text_color(text).opacity(0.35),
        };
    }
    let button = button
        .bg(fill)
        .border_color(edge)
        .text_color(text)
        .hover(move |style| style.bg(hover))
        .active(move |style| style.bg(pressed));
    focusable(button, focus, s)
}

/// A button with words on it.
pub fn push_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Kind,
    enabled: bool,
    s: Style,
    focus: Option<&FocusHandle>,
) -> Control {
    let label: SharedString = label.into();
    let button = plate(id.into(), s)
        .px(px(s.m.pad))
        .justify_center()
        .role(Role::Button)
        .aria_label(label.clone())
        .child(label);
    filled(button, kind, enabled, s, focus)
}

/// A square button with one mark on it, named `label` to assistive technology.
pub fn icon_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: IconName,
    kind: Kind,
    enabled: bool,
    s: Style,
    focus: Option<&FocusHandle>,
) -> Control {
    let (_, _, _, text, _) = paint(kind, s);
    let size = s.m.control + 2.;
    let button = plate(id.into(), s)
        .size(px(size))
        .rounded(px(10.))
        .justify_center()
        .role(Role::Button)
        .aria_label(label.into())
        .child(mark(icon, 16., text));
    filled(button, kind, enabled, s, focus)
}

/// A mark that is a button without a plate, as the title bar's are: quiet until the pointer is on it.
pub fn quiet_icon_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: IconName,
    enabled: bool,
    s: Style,
    focus: Option<&FocusHandle>,
) -> Control {
    let c = s.c;
    let button = div()
        .id(id.into())
        .test_support()
        .size(px(30.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(s.m.radius))
        .role(Role::Button)
        .aria_label(label.into())
        .child(mark(icon, 15., c.secondary));
    if !enabled {
        return button.opacity(0.4);
    }
    let button = button
        .hover(move |style| style.bg(c.control_hover))
        .active(move |style| style.bg(c.control_pressed));
    focusable(button, focus, s)
}

/// A few choices side by side on a quiet track, the picked one on a raised plate. Each part is as
/// wide as the others. `focus` and `change` have one of each for every choice, in order.
#[allow(clippy::too_many_arguments)]
pub fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    label: &'static str,
    options: &[(T, &'static str)],
    value: T,
    enabled: bool,
    width: f32,
    s: Style,
    focus: Vec<Option<FocusHandle>>,
    mut change: Vec<Listener>,
) -> Control {
    let c = s.c;
    let mut group = div()
        .id(id)
        .test_support()
        .h(px(s.m.control))
        .w(px(width))
        .p(px(3.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(s.m.radius + 1.))
        .bg(c.muted)
        .border_1()
        .border_color(c.separator)
        .text_size(px(s.m.small))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .role(Role::RadioGroup)
        .aria_label(label)
        .when(!enabled, |group| group.opacity(0.55));
    change.truncate(options.len());
    let mut change = change.into_iter();
    for (index, (option, words)) in options.iter().copied().enumerate() {
        let pressed = change.next();
        let picked = option == value;
        let part = div()
            .id((id, index))
            .test_support()
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(s.m.radius - 2.))
            .border_1()
            .role(Role::RadioButton)
            .aria_label(words)
            .aria_toggled(if picked { Toggled::True } else { Toggled::False })
            .aria_selected(picked)
            .child(words);
        let part = if picked {
            part.bg(c.control).border_color(c.control_edge).text_color(c.label)
        } else {
            part.border_color(Hsla::transparent_black()).text_color(c.secondary)
        };
        let part = if let (true, false, Some(pressed)) = (enabled, picked, pressed) {
            focusable(
                part.hover(move |style| style.text_color(c.label)).on_click(pressed),
                focus.get(index).and_then(Option::as_ref),
                s,
            )
        } else {
            part
        };
        group = group.child(part);
    }
    group
}

/// A pop-up button: what is chosen, and the mark that a menu of the others opens from it. Where it
/// was drawn is kept in `area`, for the menu.
pub fn pop_up_button(
    id: &'static str,
    label: &'static str,
    shown: impl Into<SharedString>,
    enabled: bool,
    s: Style,
    focus: Option<&FocusHandle>,
    area: &Area,
) -> Control {
    let c = s.c;
    let shown: SharedString = shown.into();
    let area = area.clone();
    let button = plate(id.into(), s)
        .relative()
        .w_full()
        .flex_1()
        .min_w_0()
        .gap(px(8.))
        .pl(px(s.m.pad))
        .pr(px(9.))
        .justify_between()
        .font_weight(FontWeight::NORMAL)
        .role(Role::ComboBox)
        .aria_label(label)
        .aria_expanded(false)
        .aria_description(shown.clone())
        .child(
            canvas(move |bounds, _, _| area.set(Some(bounds)), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .child(div().min_w_0().overflow_hidden().text_ellipsis().child(shown))
        .child(mark(IconName::ChevronsUpDown, 14., c.tertiary));
    filled(button, Kind::Plain, enabled, s, focus)
}

/// A field to write in, named `label` to assistive technology.
pub fn text_field(state: &Entity<InputState>, label: &'static str, focused: bool, s: Style) -> Div {
    let c = s.c;
    div()
        .h(px(s.m.field))
        .w_full()
        .min_w_0()
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(px(s.m.radius))
        .bg(c.field)
        .border_1()
        .border_color(if focused { c.focus } else { c.field_edge })
        .text_size(px(s.m.body))
        .when(focused, |field| {
            field.shadow(vec![BoxShadow::new(px(0.), px(0.), c.focus.opacity(0.28)).spread_radius(px(3.))])
        })
        .child(bare_field(state, label, s))
}

/// The words of a field alone, with no plate of their own: for a card that is the field.
pub fn bare_field(state: &Entity<InputState>, label: &'static str, s: Style) -> impl IntoElement {
    Input::new(state)
        .appearance(false)
        .with_size(Size::XSmall)
        .text_size(px(s.m.body))
        .aria_label(label)
        .w_full()
}

/// Words that open something, in the link colour.
pub fn link(id: &'static str, label: impl Into<SharedString>, s: Style, focus: Option<&FocusHandle>) -> Control {
    let label: SharedString = label.into();
    let element = div()
        .id(id)
        .test_support()
        .h(px(s.m.control - 4.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(s.m.radius))
        .whitespace_nowrap()
        .text_size(px(s.m.small))
        .font_weight(FontWeight::MEDIUM)
        .text_color(s.c.link)
        .role(Role::Link)
        .aria_label(label.clone())
        .hover(move |style| style.bg(s.c.control_hover))
        .active(|style| style.opacity(0.7))
        .child(label);
    focusable(element, focus, s)
}

/// Words that are a button without a plate: quiet until the pointer is on them.
pub fn quiet_button(id: &'static str, label: impl Into<SharedString>, s: Style, focus: Option<&FocusHandle>) -> Control {
    let label: SharedString = label.into();
    let c = s.c;
    let element = div()
        .id(id)
        .test_support()
        .h(px(s.m.control - 4.))
        .min_w_0()
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(s.m.radius))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_size(px(s.m.small))
        .text_color(c.tertiary)
        .role(Role::Button)
        .aria_label(label.clone())
        .hover(move |style| style.bg(c.control_hover).text_color(c.label))
        .active(move |style| style.text_color(c.label))
        .child(label);
    focusable(element, focus, s)
}

/// Back to the page this one was opened from, named "Back".
pub fn back_button(s: Style, focus: Option<&FocusHandle>) -> Control {
    quiet_icon_button("back", "Back", IconName::ArrowLeft, true, s, focus).aria_keyshortcuts(if s.platform == Platform::Mac {
        "Escape Meta+["
    } else {
        "Escape Alt+ArrowLeft"
    })
}

/// A card: what sits on the window, a little above it.
pub fn group(s: Style) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(s.m.group_radius))
        .bg(s.c.group)
        .border_1()
        .border_color(s.c.group_edge)
        .shadow(s.lift())
}

/// The line between two rows of a card.
pub fn rule(s: Style) -> impl IntoElement {
    div().h(px(1.)).mx(px(14.)).bg(s.c.separator)
}

/// A row of a card: its name, with a few words about it under, and its controls at the end.
pub fn row(name: impl Into<SharedString>, about: Option<SharedString>, s: Style) -> Div {
    let mut words = div()
        .min_w_0()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(1.))
        .child(div().text_size(px(s.m.body)).font_weight(FontWeight::MEDIUM).child(name.into()));
    if let Some(about) = about {
        words = words.child(div().text_size(px(s.m.small)).text_color(s.c.secondary).child(about));
    }
    div()
        .min_h(px(s.m.control + 22.))
        .px(px(14.))
        .py(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(words)
}

/// Words under a control, about it.
pub fn note(text: impl Into<SharedString>, color: Hsla, s: Style) -> Div {
    div()
        .text_size(px(s.m.small))
        .line_height(px(s.m.small + 5.))
        .text_color(color)
        .child(text.into())
}

/// A page's title.
pub fn title(text: &'static str, s: Style) -> AnyElement {
    div()
        .id("title")
        .test_support()
        .role(Role::Heading)
        .aria_level(1)
        .aria_label(text)
        .text_size(px(s.m.title))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
        .into_any_element()
}
