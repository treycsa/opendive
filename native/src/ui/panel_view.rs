//! The panel, drawn: everything here is read from [`Panel`], and every press is told to it. What
//! the panel says and does is decided there, and tested there; this only lays it out.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{IconName, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, BoxShadow, ClickEvent, ClipboardItem, Context, Entity, ExternalPaths, FocusHandle, Focusable,
    FontWeight, Hsla, Image, ImageFormat, KeyDownEvent, ModifiersChangedEvent, MouseButton, MouseDownEvent, ObjectFit, Pixels, Role,
    ScrollHandle, SharedString, Subscription, Window, canvas, div, img, px,
};
use opendive_window::menu::{self, Place};

use crate::desktop::{
    Message, Microphone, Mode, NoiseFilter, PhrasePause, PointerSpeed, Shot, SpeechSpeed, SpeechThreshold, Spot, VisionMode,
};
use crate::model_settings::{CUSTOM, PROVIDERS, Said};
use crate::panel::{Answer, Entry, LEVELS, Offer, Page, Panel, Voice, is_spoken};
use crate::preview::{Area as PictureArea, frame_point};
use crate::steps::{step_place, step_title};
use crate::ui::assets::icon;
use crate::ui::controls::{
    self, Area, Control, Kind, Listener, back_button, bare_field, group, icon_button, link, mark, pop_up_button, push_button, quiet_button,
    quiet_icon_button, rule, segmented,
};
use crate::ui::keys::{Held, let_go, modifier, press_of};
use crate::ui::menus::{Minimize, Zoom};
use crate::ui::theme::{FONT, Platform, Style};
use crate::voice_language::VoiceLanguageSetting;
use opendive_core::Command;

/// When the panel last lost the keyboard, for the tray icon: see [`crate::place::JUST_LEFT`].
pub type Left = Rc<Cell<Option<Instant>>>;

pub struct PanelView {
    panel: Panel,
    /// The system's look, read again when the window's appearance changes or it comes in front.
    style: Style,
    /// The controls that take the keyboard by Tab, each with its own handle.
    focus: RefCell<HashMap<SharedString, FocusHandle>>,
    /// Where the pop-up buttons were drawn, for their menus.
    provider_area: Area,
    microphone_area: Area,
    language_area: Area,
    model_area: Area,
    vision_area: Area,
    display_area: Area,
    command: Entity<InputState>,
    key: Entity<InputState>,
    address: Entity<InputState>,
    model_name: Entity<InputState>,
    /// How many times the cursor was put in the box, as far as this has done it.
    focused: u64,
    /// The picture of the screen, decoded once for each shot.
    picture: Option<(Arc<[u8]>, Arc<Image>)>,
    /// The newest authenticated camera frame, decoded once for each preview update.
    camera_picture: Option<(Arc<[u8]>, Arc<Image>)>,
    /// Where the picture was drawn, to find the place that was clicked.
    picture_area: Rc<Cell<Option<PictureArea>>>,
    /// The panel's own focus, which keys come to when nothing in it has the keyboard: on a page with
    /// no field, Esc still goes back and Ctrl+Space still opens the microphone.
    own: FocusHandle,
    /// The modifiers held, to say when one was let go.
    held: Held,
    steps: ScrollHandle,
    /// How long the list was, and its status, when this last looked: a new line is scrolled to.
    listed: (usize, &'static str),
    left: Left,
    _subscriptions: Vec<Subscription>,
}

impl PanelView {
    pub fn new(panel: Panel, left: Left, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let command = cx.new(|cx| InputState::new(window, cx));
        let key = cx.new(|cx| InputState::new(window, cx).masked(true));
        let address = cx.new(|cx| InputState::new(window, cx).placeholder("http://localhost:1234/v1"));
        let model_name = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&command, window, |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let line = state.read(cx).value();
                    this.panel.type_line(&line);
                    this.after(window, cx);
                }
                InputEvent::PressEnter { .. } => {
                    this.panel.submit();
                    this.after(window, cx);
                }
                _ => {}
            }),
            cx.subscribe_in(&key, window, |this, state, event: &InputEvent, window, cx| {
                let key = state.read(cx).value();
                this.field(event, window, cx, |settings| settings.write_key(&key));
            }),
            cx.subscribe_in(&address, window, |this, state, event: &InputEvent, window, cx| {
                let address = state.read(cx).value();
                this.field(event, window, cx, |settings| settings.write_address(&address));
            }),
            cx.subscribe_in(&model_name, window, |this, state, event: &InputEvent, window, cx| {
                let name = state.read(cx).value();
                this.field(event, window, cx, |settings| settings.write_model(&name));
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                this.restyle(window, cx);
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                // The system's settings may have changed while another app was in front.
                this.restyle(window, cx);
                if !window.is_window_active() {
                    this.left.set(Some(Instant::now()));
                    if let Some(settings) = this.panel.settings_mut() {
                        settings.shortcut.blur();
                        settings.push_to_talk.blur();
                    }
                    cx.notify();
                }
            }),
        ];
        let style = Style::read(window);
        cx.set_reduce_motion(style.reduce_motion);
        style.apply_to_kit(window, cx);
        let mut view = Self {
            panel,
            style,
            focus: RefCell::default(),
            provider_area: Area::default(),
            microphone_area: Area::default(),
            language_area: Area::default(),
            model_area: Area::default(),
            vision_area: Area::default(),
            display_area: Area::default(),
            command,
            key,
            address,
            model_name,
            focused: 0,
            picture: None,
            camera_picture: None,
            picture_area: Rc::default(),
            own: cx.focus_handle(),
            held: Held::default(),
            steps: ScrollHandle::new(),
            listed: (0, ""),
            left,
            _subscriptions: subscriptions,
        };
        view.after(window, cx);
        view
    }

    /// Toggles hands-free microphone mute and refreshes the panel.
    pub fn toggle_mute(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel.toggle_mute();
        self.after(window, cx);
    }

    fn restyle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let style = Style::read(window);
        cx.set_reduce_motion(style.reduce_motion);
        style.apply_to_kit(window, cx);
        self.style = style;
        cx.notify();
    }

    /// Something came back from the computer.
    pub fn receive(&mut self, message: Message, window: &mut Window, cx: &mut Context<Self>) {
        self.panel.receive(message);
        self.after(window, cx);
    }

    /// Opens one supported local note in its default app, then stages a short task in the composer.
    /// The note's contents and path are not read or added to the model prompt.
    fn drop_note(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        let result = crate::notes::validate_drop(paths.paths())
            .map_err(str::to_owned)
            .and_then(|path| open::that(path).map_err(|_| "OpenDive could not open that note.".to_owned()));
        match result {
            Ok(()) => self.panel.suggest(crate::notes::DROPPED_NOTE_TASK),
            Err(problem) => self.panel.note_drop_problem(&problem),
        }
        self.after(window, cx);
    }

    /// A field of the model settings was written in, or Enter pressed there, which saves.
    fn field(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
        write: impl FnOnce(&mut crate::model_settings::ModelSettings),
    ) {
        match event {
            InputEvent::Change => {
                if let Some(settings) = self.panel.model_settings_mut() {
                    write(settings);
                }
            }
            InputEvent::PressEnter { .. } => {
                if self.panel.model_settings().is_some_and(|settings| settings.ready()) {
                    self.panel.save_model();
                }
            }
            _ => return,
        }
        self.after(window, cx);
    }

    /// Brings what is drawn by others, the fields and the list, in step with the panel, and draws again.
    fn after(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        set(&self.command, self.panel.line(), window, cx);
        let placeholder = self.panel.placeholder();
        self.command.update(cx, |state, cx| state.set_placeholder(placeholder, window, cx));
        if self.panel.focus() != self.focused {
            self.focused = self.panel.focus();
            self.command.update(cx, |state, cx| state.focus(window, cx));
        }
        if let Some(settings) = self.panel.model_settings() {
            let (key, address, name) = (
                settings.key().to_owned(),
                settings.address().to_owned(),
                settings.model_name().to_owned(),
            );
            let key_placeholder = settings.key_placeholder();
            let name_placeholder = settings.model_by_hand().unwrap_or("model-name");
            set(&self.key, &key, window, cx);
            set(&self.address, &address, window, cx);
            set(&self.model_name, &name, window, cx);
            self.key.update(cx, |state, cx| state.set_placeholder(key_placeholder, window, cx));
            self.model_name
                .update(cx, |state, cx| state.set_placeholder(name_placeholder, window, cx));
        }
        if let Some(shot) = self.panel.screen().and_then(|(shot, _, _)| shot)
            && !self.picture.as_ref().is_some_and(|(bytes, _)| Arc::ptr_eq(bytes, &shot.preview))
        {
            let image = Arc::new(Image::from_bytes(ImageFormat::Jpeg, shot.preview.to_vec()));
            self.picture = Some((shot.preview.clone(), image));
        }
        if let Some(frame) = self.panel.camera().and_then(|session| session.latest()) {
            if !self
                .camera_picture
                .as_ref()
                .is_some_and(|(bytes, _)| Arc::ptr_eq(bytes, &frame.jpeg))
            {
                let image = Arc::new(Image::from_bytes(ImageFormat::Jpeg, frame.jpeg.to_vec()));
                self.camera_picture = Some((frame.jpeg, image));
            }
        } else {
            self.camera_picture = None;
        }
        let listed = (self.panel.entries().len(), self.panel.status());
        if listed != self.listed {
            self.listed = listed;
            self.steps.scroll_to_bottom();
        }
        cx.notify();
    }

    /// The panel this draws.
    pub fn panel(&self) -> &Panel {
        &self.panel
    }

    /// Does `act` to the panel, then brings the drawing in step, as a press does.
    pub fn act(&mut self, window: &mut Window, cx: &mut Context<Self>, act: impl FnOnce(&mut Panel)) {
        act(&mut self.panel);
        self.after(window, cx);
    }

    /// A press handler that tells the panel, then draws again.
    fn on(
        &self,
        cx: &mut Context<Self>,
        act: impl Fn(&mut Panel) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static {
        cx.listener(move |this, _: &ClickEvent, window, cx| this.act(window, cx, &act))
    }

    /// Keys before the field in front has them: M toggles mute while the panel is active and no
    /// text field is focused. Ctrl+Space is the microphone anywhere in the window, and while a
    /// shortcut is being recorded every key goes to it.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let press = press_of(
            &keystroke.key,
            keystroke.key_char.as_deref(),
            held(keystroke.modifiers),
            event.is_held,
        );
        if let Some(settings) = self.panel.settings_mut()
            && settings.shortcut.recording()
        {
            settings.shortcut.key_down(&press);
            cx.stop_propagation();
            return self.after(window, cx);
        }
        if let Some(settings) = self.panel.settings_mut()
            && settings.push_to_talk.recording()
        {
            settings.push_to_talk.key_down(&press);
            cx.stop_propagation();
            return self.after(window, cx);
        }
        let alone = !press.ctrl && !press.shift && !press.alt && !press.meta;
        let text_field_focused = self.command.read(cx).focus_handle(cx).is_focused(window)
            || self.key.read(cx).focus_handle(cx).is_focused(window)
            || self.address.read(cx).focus_handle(cx).is_focused(window)
            || self.model_name.read(cx).focus_handle(cx).is_focused(window);
        if alone && press.code == "KeyM" && !event.is_held && !text_field_focused {
            cx.stop_propagation();
            return self.toggle_mute(window, cx);
        }
        if press.code == "Space" && press.ctrl && !press.shift && !press.alt && !press.meta {
            cx.stop_propagation();
            self.act(window, cx, |panel| panel.key_down(&press));
            return;
        }
        // Back from a page: Esc, and the system's own key for back, Cmd-[ on macOS and Alt-Left on Windows.
        let back = (press.code == "Escape" && alone)
            || match self.style.platform {
                Platform::Mac => press.code == "BracketLeft" && press.meta && !press.ctrl && !press.alt && !press.shift,
                Platform::Windows => press.code == "ArrowLeft" && press.alt && !press.ctrl && !press.meta && !press.shift,
            };
        if back && self.panel.page().is_some() {
            cx.stop_propagation();
            self.act(window, cx, go_back);
        }
    }

    fn modifiers_changed(&mut self, event: &ModifiersChangedEvent, window: &mut Window, cx: &mut Context<Self>) {
        let now = held(event.modifiers);
        let gone = let_go(self.held, now);
        self.held = now;
        if let Some(settings) = self.panel.settings_mut()
            && settings.shortcut.recording()
        {
            for name in gone.iter().copied() {
                settings.shortcut.key_up(&modifier(name, now));
            }
            self.after(window, cx);
        }
        if let Some(settings) = self.panel.settings_mut()
            && settings.push_to_talk.recording()
        {
            for name in gone {
                settings.push_to_talk.key_up(&modifier(name, now));
            }
            self.after(window, cx);
        }
    }

    // What is drawn.

    /// The handle by which a control takes the keyboard, where the system's controls do.
    fn handle(&self, id: impl Into<SharedString>, cx: &gpui_kit::App) -> Option<FocusHandle> {
        if !self.style.keyboard {
            return None;
        }
        Some(
            self.focus
                .borrow_mut()
                .entry(id.into())
                .or_insert_with(|| cx.focus_handle())
                .clone(),
        )
    }

    fn listener(&self, cx: &mut Context<Self>, act: impl Fn(&mut Panel) + 'static) -> Listener {
        Box::new(self.on(cx, act))
    }

    /// Opens the system's menu of `items` over the pop-up button drawn at `area`; the one picked is
    /// told to the panel by `chosen`, with its place in `items`.
    fn open_menu(
        &self,
        area: &Area,
        items: Vec<String>,
        selected: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
        chosen: impl FnOnce(&mut Panel, usize) + 'static,
    ) {
        let Some(bounds) = area.get() else { return };
        let number = |pixels: Pixels| f64::from(f32::from(pixels));
        let place = Place {
            x: number(bounds.origin.x),
            y: number(bounds.origin.y),
            width: number(bounds.size.width),
            height: number(bounds.size.height),
        };
        let this = cx.weak_entity();
        let later = window.to_async(cx);
        menu::pop_up(window, items, selected, place, move |picked| {
            let (Some(index), mut later) = (picked, later) else { return };
            // The window may be gone by now, and then so is the choice.
            let _ = later.update(|window, cx| this.update(cx, |view, cx| view.act(window, cx, |panel| chosen(panel, index))));
        });
    }

    /// The window's own top edge: the mark and the name, the newer version when there is one, and the
    /// settings. It moves the window, and on Windows it has the window's buttons at its end.
    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let name = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .size(px(20.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(BRAND)
                    .child(gpui_kit::svg().path(icon("mark")).size(px(20.)).text_color(Hsla::white())),
            )
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child("opendive"));
        let mut tools = div().flex().items_center().gap(px(2.)).pr(px(6.));
        if let Some(newer) = self.panel.newer() {
            // A button in the bar takes its own presses: the bar under it would move the window.
            tools = tools.child(
                link("newer", newer, s, self.handle("newer", cx).as_ref())
                    .occlude()
                    .on_click(self.on(cx, Panel::get_update)),
            );
        }
        let locked = self.panel.settings_locked();
        let settings = quiet_icon_button(
            "settings",
            "Settings",
            IconName::Settings,
            !locked,
            s,
            self.handle("settings", cx).as_ref(),
        )
        .occlude();
        tools = tools.child(if locked {
            settings
        } else {
            settings.on_click(self.on(cx, Panel::press_settings))
        });
        TitleBar::new()
            .h(px(44.))
            .bg(s.c.window)
            .border_color(Hsla::transparent_black())
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(name)
                    .child(tools),
            )
    }

    /// The website, from the app's menu.
    pub fn get_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.act(window, cx, Panel::get_update);
    }

    fn main(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(12.))
            .pt(px(4.))
            .pb(px(12.));
        let screen = self.panel.screen();
        // Nothing asked yet: two things to try, so the window is not bare. In dry-run they sit under the picture.
        let bare = self.panel.fresh();
        if let Some((shot, looking, aim)) = screen {
            body = body.child(self.screen(shot, looking, aim, cx));
        }
        body = body.child(
            div()
                .id("steps")
                .test_support()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.steps)
                .px(px(4.))
                .child(if bare {
                    self.welcome(cx).into_any_element()
                } else {
                    self.step_list().into_any_element()
                }),
        );
        if let Some(id) = self.panel.review_fleet() {
            let s = self.style;
            let approve = push_button(
                "fleet-accept",
                "Run here",
                Kind::Default,
                self.panel.line().is_empty(),
                s,
                self.handle("fleet-accept", cx).as_ref(),
            )
            .on_click(self.on(cx, move |panel| {
                if panel.review_fleet() == Some(id) {
                    panel.accept_fleet()
                }
            }));
            let decline = push_button(
                "fleet-decline",
                "Decline",
                Kind::Plain,
                true,
                s,
                self.handle("fleet-decline", cx).as_ref(),
            )
            .on_click(self.on(cx, move |panel| {
                if panel.review_fleet() == Some(id) {
                    panel.decline_fleet()
                }
            }));
            body = body
                .child(controls::note(
                    "Review the request above. Say “Run fleet goal” or “Decline fleet goal”.",
                    s.c.secondary,
                    s,
                ))
                .child(div().flex().gap(px(8.)).child(decline).child(approve));
        }
        if let Some(id) = self.panel.review_camera() {
            let s = self.style;
            let allow = push_button(
                "camera-allow",
                "Allow camera once",
                Kind::Default,
                true,
                s,
                self.handle("camera-allow", cx).as_ref(),
            )
            .on_click(self.on(cx, move |panel| {
                if panel.review_camera() == Some(id) {
                    panel.accept_camera();
                }
            }));
            let decline = push_button(
                "camera-decline",
                "Decline",
                Kind::Plain,
                true,
                s,
                self.handle("camera-decline", cx).as_ref(),
            )
            .on_click(self.on(cx, move |panel| {
                if panel.review_camera() == Some(id) {
                    panel.decline_camera();
                }
            }));
            let always = push_button(
                "camera-always-allow",
                "Always allow this controller",
                Kind::Plain,
                true,
                s,
                self.handle("camera-always-allow", cx).as_ref(),
            )
            .on_click(self.on(cx, move |panel| {
                if panel.review_camera() == Some(id) {
                    panel.always_allow_camera();
                }
            }));
            body = body
                .child(controls::note(
                    "Review the named source and recipient. “Allow camera once” starts one preview. “Always allow this controller” remembers this exact enrolled controller on this Mac. By voice, say “allow camera” to remember this controller, “allow camera once” for one preview, or “decline camera”.",
                    s.c.secondary,
                    s,
                ))
                .child(div().flex().flex_wrap().gap(px(8.)).child(decline).child(allow).child(always));
        }
        if self.panel.camera().is_some() {
            body = body.child(self.camera_preview());
        }
        if !self.panel.fleet_targets.is_empty() {
            let s = self.style;
            let mut stops = div().flex().flex_wrap().gap(px(6.));
            for target in &self.panel.fleet_targets {
                let name = target.name.clone();
                let id = SharedString::from(format!("stop-fleet-{name}"));
                let stop = target.stop.clone();
                let button = push_button(
                    id.clone(),
                    format!("Stop {name}"),
                    Kind::Plain,
                    !stop.asked(),
                    s,
                    self.handle(id, cx).as_ref(),
                )
                .on_click(self.on(cx, move |_| stop.ask()));
                stops = stops.child(button);
            }
            body = body.child(stops);
        }
        if let Some(answer) = self.panel.answer() {
            body = body.child(self.answer(answer, cx));
        }
        if let Some(offer) = self.panel.offer() {
            body = body.child(self.voice_offer(offer, cx));
        }
        body.child(self.composer(window, cx))
    }

    fn screen(&self, shot: Option<&Shot>, looking: bool, aim: Option<Spot>, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let c = s.c;
        let mut frame = div()
            .id("screen")
            .test_support()
            .relative()
            .w_full()
            .aspect_ratio(16. / 9.)
            .flex_shrink_0()
            .overflow_hidden()
            .rounded(px(s.m.group_radius))
            .bg(c.group)
            .border_1()
            .border_color(c.separator);
        match (shot, &self.picture) {
            (Some(shot), Some((_, image))) => {
                let area = self.picture_area.clone();
                let frame_size = shot.frame;
                frame = frame
                    .role(Role::Image)
                    .aria_label("The screen, as the model sees it")
                    .aria_description("Click a place to aim the command at it.")
                    .child(img(image.clone()).size_full().object_fit(ObjectFit::Fill).cursor_crosshair())
                    // Where the picture is, kept as it is drawn.
                    .child(
                        canvas(move |bounds, _, _| area.set(Some(area_of(bounds))), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            let Some(area) = this.picture_area.get() else { return };
                            let pointer = (f64::from(f32::from(event.position.x)), f64::from(f32::from(event.position.y)));
                            if let Some(place) = frame_point(frame_size, area, pointer) {
                                this.act(window, cx, |panel| panel.pick(place));
                            }
                        }),
                    );
                if let Some(aim) = aim {
                    frame = frame.child(aim_mark(aim, s));
                }
                // Over the picture, a button as the system draws over pictures: dark and see-through.
                let again = div()
                    .id("look-again")
                    .test_support()
                    .absolute()
                    .right(px(8.))
                    .bottom(px(8.))
                    .h(px(s.m.control))
                    .px(px(s.m.pad))
                    .flex()
                    .items_center()
                    .rounded(px(s.m.radius))
                    .text_size(px(s.m.small + 1.))
                    .text_color(Hsla::white())
                    .bg(Hsla::black().opacity(0.6))
                    .role(Role::Button)
                    .aria_label("Look Again")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child("Look Again");
                frame = frame.child(if looking {
                    again.opacity(0.5)
                } else {
                    again
                        .active(|style| style.bg(Hsla::black().opacity(0.75)))
                        .on_click(self.on(cx, Panel::look))
                });
            }
            _ => {
                let look = push_button(
                    "look",
                    self.panel.look_label(),
                    Kind::Default,
                    !looking,
                    s,
                    self.handle("look", cx).as_ref(),
                );
                frame = frame.flex().items_center().justify_center().child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .child(if looking { look } else { look.on_click(self.on(cx, Panel::look)) })
                        .child(controls::note("Steps point to places on this picture.", c.secondary, s)),
                );
            }
        }
        if looking {
            let sweep = div().absolute().size_full().bg(Hsla::white());
            // Kept still when the system asks for less movement.
            frame = frame.child(if s.reduce_motion {
                sweep.opacity(0.08).into_any_element()
            } else {
                sweep
                    .with_animation("looking", Animation::new(Duration::from_millis(900)).repeat(), |sweep, delta| {
                        sweep.opacity(0.18 * (1.0 - (2.0 * delta - 1.0).abs()))
                    })
                    .into_any_element()
            });
        }
        let info = div()
            .mt(px(6.))
            .px(px(2.))
            .flex()
            .justify_between()
            .text_size(px(s.m.small))
            .text_color(c.secondary);
        let info = match self.panel.shot_info() {
            Some(about) => info.child(about).child("Click the picture to aim"),
            None => info,
        };
        div().flex_shrink_0().child(frame).child(info)
    }

    fn camera_preview(&self) -> impl IntoElement {
        let s = self.style;
        let c = s.c;
        let Some(session) = self.panel.camera() else {
            return div().into_any_element();
        };
        let status = if session.stop_requested() {
            "Stopping camera sharing…".to_owned()
        } else if session.active() {
            "Camera active".to_owned()
        } else {
            "Waiting for camera permission or first frame".to_owned()
        };
        let image = self
            .camera_picture
            .as_ref()
            .filter(|_| session.latest().is_some())
            .map(|(_, image)| image.clone());
        let mut preview = div()
            .id("camera-preview")
            .test_support()
            .w_full()
            .max_h(px(260.))
            .aspect_ratio(4. / 3.)
            .flex_shrink_0()
            .overflow_hidden()
            .rounded(px(s.m.group_radius))
            .bg(c.group)
            .border_1()
            .border_color(c.separator)
            .role(Role::Image)
            .aria_label(format!("Camera preview from {} to {}", session.source, session.recipient));
        if let Some(image) = image {
            preview = preview.child(img(image).size_full().object_fit(ObjectFit::Contain));
        } else {
            preview = preview
                .flex()
                .items_center()
                .justify_center()
                .child(controls::note(status.clone(), c.secondary, s));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(controls::note(
                format!("{status} · {} → {} · say “stop camera” to end", session.source, session.recipient),
                if session.active() { c.accent } else { c.secondary },
                s,
            ))
            .child(preview)
            .into_any_element()
    }

    fn camera_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let c = s.c;
        let Some(session) = self.panel.camera() else {
            return div().into_any_element();
        };
        let id = session.id;
        let stop = push_button(
            "camera-stop",
            "Stop camera",
            Kind::Plain,
            !session.stop_requested(),
            s,
            self.handle("camera-stop", cx).as_ref(),
        )
        .on_click(self.on(cx, move |panel| {
            if panel.camera().is_some_and(|active| active.id == id) {
                panel.stop_camera();
            }
        }));
        let model_sharing = session.model_share_enabled();
        let model_share = push_button(
            "camera-model-share",
            if model_sharing { "Stop model feed" } else { "Share with model" },
            Kind::Plain,
            session.active() && !session.stop_requested(),
            s,
            self.handle("camera-model-share", cx).as_ref(),
        )
        .on_click(self.on(cx, move |panel| {
            if panel.camera().is_some_and(|active| active.id == id) {
                panel.set_camera_model_sharing(!model_sharing);
            }
        }));
        let room_sharing = session.roundtable_shared_with_any_room();
        let room_share = room_sharing.then(|| {
            push_button(
                "camera-roundtable-share-stop",
                "Stop room feed",
                Kind::Plain,
                session.active() && !session.stop_requested(),
                s,
                self.handle("camera-roundtable-share-stop", cx).as_ref(),
            )
            .on_click(self.on(cx, Panel::stop_listen_in_camera_sharing))
        });
        div()
            .id("camera-sharing-indicator")
            .test_support()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(12.))
            .py(px(6.))
            .bg(c.group)
            .child(controls::note(
                format!(
                    "{} · model stills {} · Listen In stills {} · {} → {}",
                    if session.active() { "Camera sharing" } else { "Camera request" },
                    if model_sharing { "on" } else { "off" },
                    if room_sharing { "on" } else { "off" },
                    session.source,
                    session.recipient
                ),
                if session.active() { c.success } else { c.secondary },
                s,
            ))
            .child(model_share)
            .when_some(room_share, |container, button| container.child(button))
            .child(stop)
            .into_any_element()
    }

    /// The steps as a timeline: each goal the person gave is a stop on it, with what was done for it
    /// under it, and what is happening now last.
    fn step_list(&self) -> impl IntoElement {
        let s = self.style;
        let entries = self.panel.entries();
        let status = self.panel.status();
        let working = self.panel.stop_button().is_some();
        // The goal being worked on now: the last one, while it runs.
        let current = entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::Said(_)))
            .filter(|_| working);
        let mut list = div()
            .id("step-list")
            .test_support()
            .flex()
            .flex_col()
            .role(Role::List)
            .aria_label("Steps");
        let rows = entries.len() + usize::from(!status.is_empty());
        // What is being done now pulses: what it waits on, or else the newest line while it works.
        let pulsing = if !status.is_empty() || working { rows.checked_sub(1) } else { None };
        for (index, entry) in entries.iter().enumerate() {
            let (label, node, words) = entry_line(entry, Some(index) == current, s);
            let row = stop(node, index == 0, index + 1 == rows, Some(index) == pulsing, words, s)
                .id(("entry", index))
                .test_support()
                .role(Role::ListItem)
                .aria_label(label);
            list = list.child(row);
        }
        if !status.is_empty() {
            let status = format!("{status}…");
            let words = div().text_color(s.c.secondary).child(status.clone());
            list = list.child(
                stop(Node::Now, rows == 1, true, true, words, s)
                    .id("status")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(status),
            );
        }
        list
    }

    fn answer(&self, answer: Answer, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(controls::note(answer.hint(), s.c.secondary, s)))
            .child(push_button("no", "No", Kind::Plain, true, s, self.handle("no", cx).as_ref()).on_click(self.on(cx, Panel::press_no)))
            .child(
                push_button("yes", "Yes", Kind::Default, true, s, self.handle("yes", cx).as_ref()).on_click(self.on(cx, Panel::press_yes)),
            )
    }

    fn voice_offer(&self, offer: Offer, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let card = group(s).p(px(12.)).gap(px(10.));
        match offer {
            Offer::Asked => card
                .child("Voice needs the Whisper model (60 MB). It runs on this computer.")
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            push_button("not-now", "Not Now", Kind::Plain, true, s, self.handle("not-now", cx).as_ref())
                                .on_click(self.on(cx, Panel::leave_voice)),
                        )
                        .child(
                            push_button("download", "Download", Kind::Default, true, s, self.handle("download", cx).as_ref())
                                .on_click(self.on(cx, Panel::get_voice)),
                        ),
                ),
            Offer::Fetching(percent) => {
                let words = format!("Downloading Whisper: {percent}%");
                card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div().flex_1().min_w_0().flex().flex_col().gap(px(6.)).child(words.clone()).child(
                                div()
                                    .id("download-progress")
                                    .test_support()
                                    .role(Role::ProgressIndicator)
                                    .aria_label(words)
                                    .aria_numeric_value(percent as f64)
                                    .aria_min_numeric_value(0.)
                                    .aria_max_numeric_value(100.)
                                    .h(px(6.))
                                    .w_full()
                                    .rounded_full()
                                    .bg(s.c.control)
                                    .child(
                                        div()
                                            .h_full()
                                            .rounded_full()
                                            .bg(s.c.accent)
                                            .w(gpui_kit::relative(percent.min(100) as f32 / 100.)),
                                    ),
                            ),
                        )
                        .child(
                            push_button("cancel", "Cancel", Kind::Plain, true, s, self.handle("cancel", cx).as_ref())
                                .on_click(self.on(cx, Panel::cancel_voice)),
                        ),
                )
            }
        }
    }

    /// A few things to ask for, when nothing has been asked yet. Pressing one writes it in the box,
    /// and sends nothing.
    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let c = s.c;
        let mut list = div().w_full().flex().flex_col().gap(px(6.));
        for (index, words) in TRY.into_iter().enumerate() {
            let row = div()
                .id(("try", index))
                .test_support()
                .h(px(36.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(10.))
                .border_1()
                .border_color(c.separator)
                .text_size(px(s.m.body))
                .text_color(c.secondary)
                .role(Role::Button)
                .aria_label(words)
                .hover(move |style| style.bg(c.group).text_color(c.label))
                .active(move |style| style.bg(c.control_pressed))
                .on_click(self.on(cx, move |panel| panel.suggest(words)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(words),
                )
                .child(mark(IconName::ArrowUp, 13., c.tertiary));
            list = list.child(match self.handle(format!("try-{index}"), cx) {
                Some(handle) => row.track_focus(&handle.tab_stop(true)),
                None => row,
            });
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .gap(px(14.))
            .pb(px(6.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("What should I do?"),
                    )
                    .child(controls::note("Ask in plain words. Here are two to try.", c.secondary, s)),
            )
            .child(list)
    }

    /// The one place to ask for something: a card with the box to write in, and under it the mode,
    /// the model, the microphone and the button that sends.
    fn composer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let c = s.c;
        let panel = &self.panel;
        // The microphone: pressed once to say things instead of writing them, and again to stop.
        let (words, kind) = if panel.listen_in_active() {
            match panel.voice() {
                Voice::Off => ("Mic off", Kind::Plain),
                Voice::Listening => ("Listening", Kind::Live),
                Voice::Writing => ("Writing…", Kind::Live),
            }
        } else {
            match panel.voice() {
                Voice::Off if panel.mute_available() => ("Unmute (M)", Kind::Plain),
                Voice::Listening if panel.mute_available() => ("Listening · M mutes", Kind::Live),
                Voice::Writing if panel.mute_available() => ("Writing… · M mutes", Kind::Live),
                Voice::Off => ("Unmute · M unavailable", Kind::Plain),
                Voice::Listening => ("Listening · M unavailable", Kind::Live),
                Voice::Writing => ("Writing… · M unavailable", Kind::Live),
            }
        };
        let talk = icon_button("talk", words, IconName::Mic, kind, true, s, self.handle("talk", cx).as_ref())
            .aria_keyshortcuts(if panel.mute_available() {
                "M Control+Space"
            } else {
                "Control+Space"
            })
            .aria_description("This button toggles microphone input. M mutes live Listen-in audio while Listen In is active; otherwise M toggles microphone input. M remains typeable in text fields.")
            .on_click(self.on(cx, Panel::press_talk));
        let modes = [(Mode::DryRun, "Dry-run"), (Mode::Drive, "Drive")];
        let focus = (0..modes.len()).map(|index| self.handle(format!("mode-{index}"), cx)).collect();
        let change = modes
            .iter()
            .map(|&(mode, _)| self.listener(cx, move |panel| panel.change_mode(mode)))
            .collect();
        let mode = segmented("mode", "Mode", &modes, panel.mode(), !panel.mode_locked(), 132., s, focus, change);
        let model = if panel.has_model() {
            quiet_button("model", panel.model_label().to_owned(), s, self.handle("model", cx).as_ref())
                .aria_description("Model. Opens its settings.")
        } else {
            link("model", "Add a model", s, self.handle("model", cx).as_ref())
        };
        let listen_in = quiet_button(
            "listen-in",
            if !panel.listen_in_active() {
                "Listen in"
            } else if panel.listen_in_muted() {
                "Audio muted"
            } else {
                "Live updates"
            },
            s,
            self.handle("listen-in", cx).as_ref(),
        )
        .aria_description("Starts or stops spoken updates from active OpenDive agent runs. While active, press M to mute or resume audio, or say stop listen-in.")
        .on_click(self.on(cx, Panel::toggle_listen_in));
        let model = if panel.model_locked() {
            model.opacity(0.5)
        } else {
            model.on_click(self.on(cx, Panel::press_model))
        };
        let mut buttons = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(mode)
            .child(div().flex_1().min_w_0().flex().justify_end().child(model))
            .child(listen_in)
            .child(talk);
        if let Some(can_stop) = panel.stop_button() {
            let stop = icon_button(
                "stop",
                "Stop",
                IconName::Square,
                Kind::Plain,
                can_stop,
                s,
                self.handle("stop", cx).as_ref(),
            );
            buttons = buttons.child(if can_stop {
                stop.on_click(self.on(cx, Panel::press_stop))
            } else {
                stop
            });
        }
        let can_send = panel.can_send();
        let send = icon_button(
            "send",
            panel.send_label(),
            IconName::ArrowUp,
            Kind::Default,
            can_send,
            s,
            self.handle("send", cx).as_ref(),
        )
        .aria_keyshortcuts("Enter");
        buttons = buttons.child(if can_send {
            send.on_click(self.on(cx, Panel::submit))
        } else {
            send
        });

        let (note, failed) = panel.note();
        let roster_status = panel.listen_in_roster_status();
        let note_color = if failed {
            c.danger
        } else if panel.mode() == Mode::Drive {
            c.warning
        } else {
            c.tertiary
        };
        let focused = self.command.read(cx).focus_handle(cx).is_focused(window);
        let mut card = group(s)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| this.drop_note(paths, window, cx)))
            .rounded(px(16.))
            .p(px(8.))
            .gap(px(6.))
            .when(focused, |card| card.border_color(c.focus.opacity(0.7)))
            .child(
                div()
                    .h(px(36.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .text_size(px(s.m.body + 1.))
                    .child(bare_field(&self.command, "Command", s)),
            )
            .child(buttons);
        if let Some(status) = roster_status {
            card = card.child(
                div()
                    .id("listen-in-roster")
                    .test_support()
                    .px(px(4.))
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .child(controls::note(status, c.secondary, s)),
            );
        }
        div().flex_shrink_0().flex().flex_col().gap(px(8.)).child(card).child(
            div()
                .px(px(6.))
                .flex()
                .items_center()
                .gap(px(10.))
                .when(panel.voice() != Voice::Off, |row| row.child(waveform(panel.levels(), s)))
                .child(
                    div()
                        .id("note")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .role(Role::Status)
                        .aria_label(note.clone())
                        .child(controls::note(note, note_color, s)),
                ),
        )
    }

    /// A page's top: back to where it was opened from, and its title.
    fn header(&self, title: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(back_button(s, self.handle("back", cx).as_ref()).on_click(self.on(cx, go_back)))
            .child(controls::title(title, s))
    }

    fn page(&self, id: &'static str) -> Control {
        div()
            .id(id)
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(12.))
            .pt(px(2.))
            .pb(px(14.))
    }

    fn settings_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let c = s.c;
        let Some(settings) = self.panel.settings() else {
            return self.page("settings");
        };
        let model = if self.panel.has_model() {
            self.panel.model_label().to_owned()
        } else {
            "None".to_owned()
        };
        // The model has a page of its own, so its row opens it, as a row of System Settings does.
        let model_row = controls::row("Model", None, s)
            .id("model-row")
            .test_support()
            .rounded_t(px(s.m.group_radius))
            .role(Role::Button)
            .aria_label(format!("Model, {model}"))
            .hover(move |style| style.bg(c.control_hover))
            .active(move |style| style.bg(c.control_pressed))
            .on_click(self.on(cx, Panel::open_model_from_settings))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(c.secondary)
                    .child(model),
            )
            .child(mark(IconName::ChevronRight, 14., c.tertiary));
        let model_row = match self.handle("model-row", cx) {
            Some(handle) => model_row.track_focus(&handle.tab_stop(true)),
            None => model_row,
        };
        let mut card = group(s).child(model_row);
        if settings.shows_display_picker() {
            let choices: Vec<(u32, String)> = settings
                .displays
                .iter()
                .map(|display| {
                    let index = settings.displays.iter().position(|each| each.id == display.id).unwrap_or(0) + 1;
                    let primary = if display.primary { ", primary" } else { "" };
                    (
                        display.id,
                        format!("Display {index}{primary} · {} × {}", display.size.width, display.size.height),
                    )
                })
                .collect();
            let selected = settings.selected_display;
            let shown = choices
                .iter()
                .find(|(id, _)| Some(*id) == selected)
                .map_or_else(|| "Choose display".to_owned(), |(_, label)| label.clone());
            let button = pop_up_button(
                "display-list",
                "Display",
                shown,
                !self.panel.busy(),
                s,
                self.handle("display-list", cx).as_ref(),
                &self.display_area,
            );
            let selected_index = choices.iter().position(|(id, _)| Some(*id) == selected);
            card = card.child(rule(s)).child(
                controls::row("Screen", Some("Choose which display OpenDive watches".into()), s).child(button.on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        let items: Vec<String> = choices.iter().map(|(_, label)| label.clone()).collect();
                        let values: Vec<u32> = choices.iter().map(|(id, _)| *id).collect();
                        let area = this.display_area.clone();
                        this.open_menu(&area, items, selected_index, window, cx, move |panel, index| {
                            if let Some(id) = values.get(index) {
                                panel.select_display(*id);
                            }
                        });
                    },
                ))),
            );
            if !settings.display_problem.is_empty() {
                card = card.child(
                    div()
                        .px(px(12.))
                        .pb(px(10.))
                        .child(controls::note(settings.display_problem.clone(), c.danger, s)),
                );
            }
        } else if !settings.display_problem.is_empty() {
            card = card
                .child(rule(s))
                .child(controls::row("Screen", Some(settings.display_problem.clone().into()), s));
        }
        let speed = settings.cursor_speed.speed();
        let speeds = [
            (PointerSpeed::Slow, "Slow"),
            (PointerSpeed::Normal, "Normal"),
            (PointerSpeed::Fast, "Fast"),
        ];
        let focus = ["cursor-speed-slow", "cursor-speed-normal", "cursor-speed-fast"]
            .into_iter()
            .map(|id| self.handle(id, cx))
            .collect();
        let change = speeds
            .iter()
            .map(|&(speed, _)| {
                self.listener(cx, move |panel| {
                    if let Some(settings) = panel.settings_mut() {
                        settings.cursor_speed.choose(speed);
                    }
                })
            })
            .collect();
        let speed_picker = segmented("cursor-speed", "Cursor speed", &speeds, speed, true, 150., s, focus, change);
        let speed_row = controls::row("Cursor speed", Some("How quickly OpenDive moves the pointer".into()), s).child(speed_picker);
        card = card.child(rule(s)).child(speed_row);
        if !settings.cursor_speed.problem().is_empty() {
            card = card.child(
                div()
                    .px(px(12.))
                    .pb(px(10.))
                    .child(controls::note(settings.cursor_speed.problem().to_owned(), c.danger, s)),
            );
        }
        card = card.child(rule(s));
        let microphone_choices = settings.microphone.choices();
        let microphone_items: Vec<String> = microphone_choices.iter().map(|(_, name)| name.clone()).collect();
        let microphone_values: Vec<Option<Microphone>> = microphone_choices.iter().map(|(device, _)| device.clone()).collect();
        let selected_microphone = microphone_choices
            .iter()
            .position(|(device, _)| device.as_ref() == settings.microphone.selected());
        let microphone_button = pop_up_button(
            "microphone",
            "Microphone",
            settings.microphone.label(),
            true,
            s,
            self.handle("microphone", cx).as_ref(),
            &self.microphone_area,
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            let area = this.microphone_area.clone();
            let items = microphone_items.clone();
            let values = microphone_values.clone();
            this.open_menu(&area, items, selected_microphone, window, cx, move |panel, index| {
                if let Some(settings) = panel.settings_mut() {
                    let microphone = values.get(index).and_then(|microphone| microphone.as_ref()).cloned();
                    settings.microphone.choose(microphone);
                }
            });
        }));
        card = card.child(controls::row("Microphone", Some("Used from the next recording.".into()), s).child(microphone_button));
        if !settings.microphone.problem().is_empty() {
            card = card.child(
                div()
                    .px(px(12.))
                    .pb(px(10.))
                    .child(controls::note(settings.microphone.problem().to_owned(), c.danger, s)),
            );
        }
        let language_choices = VoiceLanguageSetting::choices();
        let language_items: Vec<String> = language_choices.iter().map(|(_, name)| name.clone()).collect();
        let language_values: Vec<Option<String>> = language_choices.iter().map(|(language, _)| language.clone()).collect();
        let selected_language = language_choices
            .iter()
            .position(|(language, _)| language.as_deref() == settings.voice_language.language());
        let language_button = pop_up_button(
            "voice-language",
            "Transcription language",
            settings.voice_language.label(),
            true,
            s,
            self.handle("voice-language", cx).as_ref(),
            &self.language_area,
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            let area = this.language_area.clone();
            let items = language_items.clone();
            let values = language_values.clone();
            this.open_menu(&area, items, selected_language, window, cx, move |panel, index| {
                if let (Some(settings), Some(language)) = (panel.settings_mut(), values.get(index)) {
                    settings.voice_language.choose(language.as_deref());
                }
            });
        }));
        card = card
            .child(rule(s))
            .child(controls::row("Language", Some("Applies to the next recording.".into()), s).child(language_button));
        if !settings.voice_language.problem().is_empty() {
            card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(
                settings.voice_language.problem().to_owned(),
                c.danger,
                s,
            )));
        }
        let shortcut = &settings.shortcut;
        if shortcut.shown() {
            let mut row = controls::row("Shortcut", Some("Shows or hides Opendive".into()), s);
            if shortcut.offers_default() {
                row = row.child(
                    push_button(
                        "default-shortcut",
                        "Use Default",
                        Kind::Plain,
                        true,
                        s,
                        self.handle("default-shortcut", cx).as_ref(),
                    )
                    .on_click(self.on(cx, |panel| {
                        if let Some(settings) = panel.settings_mut() {
                            settings.shortcut.use_default();
                        }
                    })),
                );
            }
            if let Some(keys) = shortcut.button() {
                row = row.child(
                    push_button("shortcut", keys, Kind::Plain, true, s, self.handle("shortcut", cx).as_ref())
                        .aria_description("Press, then the keys for the shortcut")
                        .on_click(self.on(cx, |panel| {
                            if let Some(settings) = panel.settings_mut() {
                                settings.shortcut.press();
                            }
                        })),
                );
            }
            card = card.child(rule(s)).child(row);
            if !shortcut.note().is_empty() {
                card = card.child(
                    div()
                        .px(px(12.))
                        .pb(px(10.))
                        .child(controls::note(shortcut.note().to_owned(), c.danger, s)),
                );
            }
        }
        let threshold_options = [
            (SpeechThreshold::Quiet, "Soft"),
            (SpeechThreshold::Normal, "Normal"),
            (SpeechThreshold::Loud, "Loud"),
        ];
        let threshold = segmented(
            "speech-threshold",
            "Minimum voice level",
            &threshold_options,
            settings.voice_preferences.activity.threshold,
            true,
            160.,
            s,
            (0..threshold_options.len())
                .map(|index| self.handle(format!("speech-threshold-{index}"), cx))
                .collect(),
            threshold_options
                .iter()
                .map(|(value, _)| {
                    let value = *value;
                    self.listener(cx, move |panel| panel.set_speech_threshold(value))
                })
                .collect(),
        );
        let noise_options = [
            (NoiseFilter::Less, "Light"),
            (NoiseFilter::Balanced, "Balanced"),
            (NoiseFilter::More, "Strong"),
        ];
        let noise = segmented(
            "noise-filter",
            "Background noise filter",
            &noise_options,
            settings.voice_preferences.activity.noise_filter,
            true,
            160.,
            s,
            (0..noise_options.len())
                .map(|index| self.handle(format!("noise-filter-{index}"), cx))
                .collect(),
            noise_options
                .iter()
                .map(|(value, _)| {
                    let value = *value;
                    self.listener(cx, move |panel| panel.set_noise_filter(value))
                })
                .collect(),
        );
        let pause_options = [
            (PhrasePause::Short, "0.5 s"),
            (PhrasePause::Normal, "0.9 s"),
            (PhrasePause::Long, "1.4 s"),
        ];
        let pause = segmented(
            "phrase-pause",
            "Pause before send",
            &pause_options,
            settings.voice_preferences.activity.pause,
            true,
            160.,
            s,
            (0..pause_options.len())
                .map(|index| self.handle(format!("phrase-pause-{index}"), cx))
                .collect(),
            pause_options
                .iter()
                .map(|(value, _)| {
                    let value = *value;
                    self.listener(cx, move |panel| panel.set_phrase_pause(value))
                })
                .collect(),
        );
        let review_options = [(true, "Review first"), (false, "Send now")];
        let review = segmented(
            "voice-transcript-review",
            "Voice transcript handling",
            &review_options,
            settings.voice_preferences.review_transcript,
            true,
            160.,
            s,
            (0..review_options.len())
                .map(|index| self.handle(format!("voice-transcript-review-{index}"), cx))
                .collect(),
            review_options
                .iter()
                .map(|(value, _)| {
                    let value = *value;
                    self.listener(cx, move |panel| panel.set_review_transcript(value))
                })
                .collect(),
        );
        let remote_audio_options = [(false, "Local only"), (true, "Allow remote")];
        let remote_audio = segmented(
            "voice-remote-audio-consent",
            "Remote microphone use",
            &remote_audio_options,
            settings.voice_preferences.allow_remote_audio,
            true,
            190.,
            s,
            (0..remote_audio_options.len())
                .map(|index| self.handle(format!("voice-remote-audio-consent-{index}"), cx))
                .collect(),
            remote_audio_options
                .iter()
                .map(|(value, _)| {
                    let value = *value;
                    self.listener(cx, move |panel| panel.set_allow_remote_audio(value))
                })
                .collect(),
        );
        let speed_options = [
            (SpeechSpeed::Normal, "1×"),
            (SpeechSpeed::Fast, "1.5×"),
            (SpeechSpeed::Double, "2×"),
        ];
        let speed = segmented(
            "speech-speed",
            "Spoken playback speed",
            &speed_options,
            settings.voice_preferences.speech_speed,
            true,
            160.,
            s,
            (0..speed_options.len())
                .map(|index| self.handle(format!("speech-speed-{index}"), cx))
                .collect(),
            speed_options
                .iter()
                .map(|(value, _)| {
                    let value = *value;
                    self.listener(cx, move |panel| panel.set_speech_speed(value))
                })
                .collect(),
        );
        card = card
            .child(rule(s))
            .child(controls::row("Voice activity", Some("Applies next time you open Talk.".into()), s))
            .child(controls::row("Voice level", Some("Accept softer speech or filter quiet sounds.".into()), s).child(threshold))
            .child(controls::row("Noise filter", Some("Stronger settings reduce steady background noise.".into()), s).child(noise))
            .child(controls::row("End pause", Some("Wait for quiet before sending the phrase.".into()), s).child(pause))
            .child(controls::row("Talk transcripts", Some("Push to talk always opens a draft.".into()), s).child(review))
            .child(controls::row(
                "Remote microphone use",
                Some("Local only keeps transcription on this computer. Allow remote sends speech to the selected provider and may use paid API calls.".into()),
                s,
            ).child(remote_audio))
            .child(rule(s))
            .child(controls::row(
                "Speech speed",
                Some("Applies to spoken replies and live Listen-in updates.".into()),
                s,
            )
            .child(speed));
        if !settings.voice_preferences_problem.is_empty() {
            card = card.child(
                div()
                    .px(px(12.))
                    .pb(px(10.))
                    .child(controls::note(settings.voice_preferences_problem.clone(), c.danger, s)),
            );
        }
        let push_to_talk = &settings.push_to_talk;
        let mut row = controls::row("Push to talk", Some("Hold to record, then release to review.".into()), s);
        if push_to_talk.offers_disable() {
            row = row.child(
                push_button(
                    "disable-push-to-talk",
                    "Disable",
                    Kind::Plain,
                    true,
                    s,
                    self.handle("disable-push-to-talk", cx).as_ref(),
                )
                .on_click(self.on(cx, |panel| {
                    if let Some(settings) = panel.settings_mut() {
                        settings.push_to_talk.disable();
                    }
                })),
            );
        }
        row = row.child(
            push_button(
                "push-to-talk",
                push_to_talk.button(),
                Kind::Plain,
                true,
                s,
                self.handle("push-to-talk", cx).as_ref(),
            )
            .aria_description("Press, then the keys to hold while recording")
            .on_click(self.on(cx, |panel| {
                if let Some(settings) = panel.settings_mut() {
                    settings.push_to_talk.press();
                }
            })),
        );
        card = card.child(rule(s)).child(row);
        if !push_to_talk.note().is_empty() {
            card = card.child(
                div()
                    .px(px(12.))
                    .pb(px(10.))
                    .child(controls::note(push_to_talk.note().to_owned(), c.danger, s)),
            );
        }
        // The folder is opened where the system shows files: named as the system names it.
        let open = if s.platform == Platform::Mac {
            "Show in Finder"
        } else {
            "Open Folder"
        };
        card = card.child(rule(s)).child(
            controls::row("Log", Some("Kept on this computer".into()), s).child(
                push_button("open-logs", open, Kind::Plain, true, s, self.handle("open-logs", cx).as_ref())
                    .on_click(self.on(cx, Panel::open_logs)),
            ),
        );
        if !settings.log_problem.is_empty() {
            card = card.child(
                div()
                    .px(px(12.))
                    .pb(px(10.))
                    .child(controls::note(settings.log_problem.clone(), c.danger, s)),
            );
        }
        if let Some(companion) = settings.chrome_companion.as_ref() {
            let copy_code = companion.pairing_code.as_ref().map(|code| {
                let code = code.clone();
                push_button(
                    "copy-chrome-pairing-code",
                    "Copy code",
                    Kind::Plain,
                    true,
                    s,
                    self.handle("copy-chrome-pairing-code", cx).as_ref(),
                )
                .aria_label("Copy Chrome companion pairing code")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                }))
            });
            let refresh = push_button(
                "refresh-chrome-companion",
                "Refresh",
                Kind::Plain,
                true,
                s,
                self.handle("refresh-chrome-companion", cx).as_ref(),
            )
            .on_click(self.on(cx, Panel::refresh_chrome_companion_status));
            let reset_pairing = if companion.available && settings.chrome_companion_reset_pending {
                Some(
                    push_button(
                        "confirm-chrome-companion-pairing-reset",
                        "Confirm reset",
                        Kind::Plain,
                        true,
                        s,
                        self.handle("confirm-chrome-companion-pairing-reset", cx).as_ref(),
                    )
                    .aria_description("Revoke the current Chrome session and create a fresh one-time pairing code.")
                    .on_click(self.on(cx, Panel::reset_chrome_companion_pairing)),
                )
            } else if companion.available {
                Some(
                    push_button(
                        "reset-chrome-companion-pairing",
                        "Reset pairing",
                        Kind::Plain,
                        true,
                        s,
                        self.handle("reset-chrome-companion-pairing", cx).as_ref(),
                    )
                    .aria_description("Review the effect of disconnecting the current Chrome extension before reset.")
                    .on_click(self.on(cx, Panel::request_chrome_companion_pairing_reset)),
                )
            } else {
                None
            };
            let cancel_pairing_reset = (companion.available && settings.chrome_companion_reset_pending).then(|| {
                push_button(
                    "cancel-chrome-companion-pairing-reset",
                    "Cancel",
                    Kind::Plain,
                    true,
                    s,
                    self.handle("cancel-chrome-companion-pairing-reset", cx).as_ref(),
                )
                .on_click(self.on(cx, Panel::cancel_chrome_companion_pairing_reset))
            });
            let connection = if companion.connected {
                "Connected to Chrome"
            } else if companion.paired {
                "Paired · waiting for Chrome"
            } else {
                "Not paired"
            };
            let mut chrome_row = controls::row("Chrome companion", Some(connection.into()), s);
            if let Some(copy_code) = copy_code {
                chrome_row = chrome_row.child(copy_code);
            }
            if let Some(reset_pairing) = reset_pairing {
                chrome_row = chrome_row.child(reset_pairing);
            }
            if let Some(cancel_pairing_reset) = cancel_pairing_reset {
                chrome_row = chrome_row.child(cancel_pairing_reset);
            }
            card = card.child(rule(s)).child(chrome_row.child(refresh));
            if settings.chrome_companion_reset_pending {
                card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(
                    "Resetting revokes the current Chrome session. A browser action already sent may still finish; inspect Chrome before retrying it.",
                    c.danger,
                    s,
                )));
            }
            let details = if let Some(code) = companion.pairing_code.as_deref() {
                format!(
                    "Pairing code: {code}. In Chrome, open chrome://extensions, enable Developer mode, choose Load unpacked for the OpenDive chrome-extension folder, then open its Options and enter this code."
                )
            } else if companion.paired {
                "The companion is paired. If Chrome lost its saved session or you are pairing another profile, reset pairing to create a fresh code.".to_owned()
            } else {
                "In Chrome, open chrome://extensions, enable Developer mode, load the OpenDive chrome-extension folder, then refresh this status.".to_owned()
            };
            card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(details, c.secondary, s)));
            if let Some(problem) = companion.problem.as_deref() {
                card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(problem.to_owned(), c.danger, s)));
            }
        }
        let checking_fleet = settings.fleet_rows.is_none();
        let refresh = push_button(
            "fleet-refresh",
            if checking_fleet { "Checking…" } else { "Refresh" },
            Kind::Plain,
            !checking_fleet,
            s,
            self.handle("fleet-refresh", cx).as_ref(),
        )
        .on_click(self.on(cx, Panel::refresh_fleet));
        card = card
            .child(rule(s))
            .child(controls::row("Fleet & CCTV", Some("Enrolled desktops · live status".into()), s).child(refresh));
        if let Some(rows) = &settings.fleet_rows {
            for row in rows {
                card = card.child(div().px(px(12.)).pb(px(8.)).child(controls::note(row.clone(), c.secondary, s)));
            }
            if rows.iter().any(|r| r.starts_with("CCTV · ")) {
                let wall = push_button(
                    "fleet-wall",
                    "Open wall",
                    Kind::Plain,
                    true,
                    s,
                    self.handle("fleet-wall", cx).as_ref(),
                )
                .on_click(self.on(cx, Panel::open_wall));
                card = card.child(controls::row("Local CCTV", Some("Opens in your browser".into()), s).child(wall));
            }
        }
        let camera_approval_count = settings.camera_auto_approval_count;
        let camera_approval_summary = match camera_approval_count {
            0 => "No controllers remembered · previews ask first".to_owned(),
            1 => "One enrolled controller remembered · previews start automatically".to_owned(),
            count => format!("{count} enrolled controllers remembered · previews start automatically"),
        };
        let camera_approval_row = controls::row("Camera auto-approval", Some(camera_approval_summary.into()), s);
        let camera_approval_row = if camera_approval_count > 0 {
            camera_approval_row.child(
                push_button(
                    "forget-camera-approvals",
                    "Forget saved approvals",
                    Kind::Plain,
                    true,
                    s,
                    self.handle("forget-camera-approvals", cx).as_ref(),
                )
                .on_click(self.on(cx, Panel::forget_camera_approvals)),
            )
        } else {
            camera_approval_row
        };
        card = card
            .child(rule(s))
            .child(camera_approval_row)
            .child(div().px(px(12.)).pb(px(10.)).child(controls::note(
            "Only the exact enrolled controller identity is remembered. Choose “Always allow this controller” or say “allow camera” during its request. Say “allow camera once” for one preview. Forget saved approvals here. macOS still controls camera permission.",
                c.secondary,
                s,
            )));
        card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(
            "Say “Ask the fleet to…” for separate desktop goals. Say “Open camera preview on a Mac name” for a private preview here; that Mac must have camera permission. During an active preview, say “share camera with the current model” to include one latest still in each computer-action model request. The provider may be remote; Listen In participants and MCP clients do not receive these frames. Say “stop sharing camera with the model” to turn this off, or “stop camera” to end the preview.",
            c.secondary,s)));
        let discovering_peers = settings.mesh_request_id.is_some();
        let refresh_peers = push_button(
            "refresh-mesh-candidates",
            if discovering_peers { "Refreshing…" } else { "Refresh" },
            Kind::Plain,
            !discovering_peers,
            s,
            self.handle("refresh-mesh-candidates", cx).as_ref(),
        )
        .on_click(self.on(cx, Panel::refresh_mesh_candidates));
        card = card
            .child(rule(s))
            .child(controls::row("Tailscale peers", Some("Reported OS only · companion not checked".into()), s).child(refresh_peers));
        match settings.mesh_candidates.as_ref() {
            None => {
                card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(
                    "Reading peer status from Tailscale…",
                    c.secondary,
                    s,
                )));
            }
            Some(Err(problem)) => {
                card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(problem.clone(), c.danger, s)));
            }
            Some(Ok(candidates)) if candidates.is_empty() => {
                card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(
                    "No peers reporting Windows, macOS, or Linux were found.",
                    c.secondary,
                    s,
                )));
            }
            Some(Ok(candidates)) => {
                for candidate in candidates {
                    let operating_system = match candidate.candidate.operating_system {
                        opendive_mesh::OperatingSystem::Windows => "Windows",
                        opendive_mesh::OperatingSystem::Macos => "macOS",
                        opendive_mesh::OperatingSystem::Linux => "Linux",
                        opendive_mesh::OperatingSystem::Unknown => "Unknown OS",
                    };
                    let reachability = match candidate.candidate.reachability {
                        opendive_mesh::Reachability::Online => "Tailscale reports online",
                        opendive_mesh::Reachability::Offline => "Tailscale reports offline",
                        opendive_mesh::Reachability::Unknown => "Tailscale reachability unknown",
                    };
                    card = card.child(controls::row(
                        format!("{} · {operating_system}", candidate.candidate.host_label),
                        Some(format!("{reachability} · Not paired").into()),
                        s,
                    ));
                }
            }
        }
        let checking_agent_bus = settings.agent_bus_request_id.is_some();
        let refresh_agent_bus = push_button(
            "refresh-agentbus-status",
            if checking_agent_bus { "Checking…" } else { "Refresh" },
            Kind::Plain,
            !checking_agent_bus,
            s,
            self.handle("refresh-agentbus-status", cx).as_ref(),
        )
        .on_click(self.on(cx, Panel::refresh_agent_bus_status));
        card = card
            .child(rule(s))
            .child(controls::row("AgentBus", Some("Local gateway · health only".into()), s).child(refresh_agent_bus));
        match settings.agent_bus_status.as_ref() {
            None => {
                card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(
                    "Checking the local AgentBus gateway…",
                    c.secondary,
                    s,
                )));
            }
            Some(Err(problem)) => {
                card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(problem.clone(), c.secondary, s)));
            }
            Some(Ok(status)) => {
                let gateway = if status.open { "open" } else { "closed" };
                let names = if status.named {
                    "named nodes enabled"
                } else {
                    "named nodes unavailable"
                };
                card = card.child(div().px(px(12.)).pb(px(10.)).child(controls::note(
                    format!("{gateway} · {names} · {} notes held · {}", status.notes_held, status.node),
                    c.secondary,
                    s,
                )));
            }
        }
        self.page("settings").child(self.header("Settings", cx)).child(card)
    }

    fn model_page(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let c = s.c;
        let Some(settings) = self.panel.model_settings() else {
            return self.page("model-settings");
        };
        let provider = settings.provider();
        let provider_label = PROVIDERS.iter().find(|(each, _)| *each == provider).map_or("", |(_, label)| *label);
        let provider_button = pop_up_button(
            "provider",
            "Provider",
            provider_label,
            true,
            s,
            self.handle("provider", cx).as_ref(),
            &self.provider_area,
        );
        let provider_button = {
            let selected = PROVIDERS.iter().position(|(each, _)| *each == provider);
            provider_button.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                let items = PROVIDERS.iter().map(|(_, label)| (*label).to_owned()).collect();
                let area = this.provider_area.clone();
                this.open_menu(&area, items, selected, window, cx, |panel, index| {
                    if let (Some(settings), Some((provider, _))) = (panel.model_settings_mut(), PROVIDERS.get(index)) {
                        settings.choose_provider(*provider);
                    }
                });
            }))
        };
        let mut form = group(s).child(field_row("Provider", provider_button, s));
        if settings.asks_address() {
            let focused = self.address.read(cx).focus_handle(cx).is_focused(window);
            form = form
                .child(rule(s))
                .child(field_row("Address", controls::text_field(&self.address, "Address", focused, s), s));
        }
        if let Some(program) = settings.program() {
            let mut said = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .text_size(px(s.m.small + 1.))
                .line_height(px(s.m.small + 6.))
                .text_color(c.secondary);
            for line in program.said {
                said = said.child(match line {
                    Said::Text(text) => div().child(text),
                    // What is to be typed into a terminal, set apart as a field is.
                    Said::Typed(typed) => div()
                        .rounded(px(s.m.radius))
                        .bg(c.field)
                        .border_1()
                        .border_color(c.field_edge)
                        .px(px(8.))
                        .py(px(4.))
                        .text_color(c.label)
                        .child(typed),
                    Said::Failed(why) => div().text_color(c.danger).child(why),
                });
            }
            let mut block = div()
                .px(px(12.))
                .py(px(10.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(program.title))
                .child(said);
            if program.check_again {
                block = block.child(
                    div().flex().child(
                        push_button(
                            "check-again",
                            "Check Again",
                            Kind::Plain,
                            true,
                            s,
                            self.handle("check-again", cx).as_ref(),
                        )
                        .on_click(self.on(cx, |panel| {
                            if let Some(settings) = panel.model_settings_mut() {
                                settings.check_again();
                            }
                        })),
                    ),
                );
            }
            form = form.child(rule(s)).child(block);
        } else if settings.asks_key() {
            let focused = self.key.read(cx).focus_handle(cx).is_focused(window);
            form = form
                .child(rule(s))
                .child(field_row("Key", controls::text_field(&self.key, "Key", focused, s), s));
            if let Some(hint) = settings.key_hint() {
                form = form.child(hint_under(hint, s));
            }
        }
        if settings.has_model() {
            let name_focused = self.model_name.read(cx).focus_handle(cx).is_focused(window);
            let control = if settings.asks_address() {
                controls::text_field(&self.model_name, "Model", name_focused, s).into_any_element()
            } else {
                self.model_menu(cx).into_any_element()
            };
            form = form.child(rule(s)).child(field_row("Model", control, s));
            if settings.model_by_hand().is_some() {
                form = form.child(field_row(
                    "",
                    controls::text_field(&self.model_name, "Model name", name_focused, s),
                    s,
                ));
            }
            if let Some(hint) = settings.model_hint() {
                form = form.child(hint_under(hint, s));
            }
            if settings.provider() != crate::desktop::Provider::ChatGpt {
                let mode = settings.vision_mode();
                let shown = match mode {
                    VisionMode::Fast => "Fast · 768 px",
                    VisionMode::Detailed => "Detailed · 1280 px",
                };
                let button = pop_up_button(
                    "vision-mode",
                    "Screen detail",
                    shown,
                    true,
                    s,
                    self.handle("vision-mode", cx).as_ref(),
                    &self.vision_area,
                );
                let selected = usize::from(mode == VisionMode::Detailed);
                let button = button.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let area = this.vision_area.clone();
                    this.open_menu(
                        &area,
                        vec!["Fast · 768 px".to_owned(), "Detailed · 1280 px".to_owned()],
                        Some(selected),
                        window,
                        cx,
                        |panel, index| {
                            if let Some(settings) = panel.model_settings_mut() {
                                let mode = if index == 0 { VisionMode::Fast } else { VisionMode::Detailed };
                                settings.choose_vision_mode(mode);
                            }
                        },
                    );
                }));
                form = form
                    .child(rule(s))
                    .child(field_row("Screen detail", button, s))
                    .child(hint_under("Fast can shorten vision turns; detailed keeps small text clearer.", s));
            }
        }
        let ready = settings.ready();
        let save = push_button("save", "Save", Kind::Default, ready, s, self.handle("save", cx).as_ref())
            .aria_keyshortcuts("Enter")
            .when(ready, |save| save.on_click(self.on(cx, Panel::save_model)));
        let forget = settings.can_forget().then(|| {
            push_button("forget", "Forget", Kind::Plain, true, s, self.handle("forget", cx).as_ref())
                .on_click(self.on(cx, Panel::forget_model))
        });
        // macOS puts the main button last, at the right; Windows puts it first.
        let actions = div().flex().justify_end().gap(px(8.));
        let actions = match s.platform {
            Platform::Mac => actions.children(forget).child(save),
            Platform::Windows => actions.child(save).children(forget),
        };
        let (note, failed) = settings.note();
        let mut page = self
            .page("model-settings")
            .child(self.header("Model", cx))
            .child(form)
            .child(actions)
            .child(controls::note(note.to_owned(), if failed { c.danger } else { c.secondary }, s));
        if let Some(spent) = settings.spent() {
            page = page.child(controls::note(spent, c.secondary, s));
        }
        page
    }

    /// The models to choose from, as a pop-up button.
    fn model_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let Some(settings) = self.panel.model_settings() else {
            return div().into_any_element();
        };
        let picked = settings.picked();
        let choices: Vec<(String, String)> = settings
            .choices()
            .into_iter()
            .map(|(value, label)| {
                let label = if value == CUSTOM { "Custom…".to_owned() } else { label };
                (value, label)
            })
            .collect();
        let shown = choices
            .iter()
            .find(|(value, _)| *value == picked)
            .map_or_else(|| picked.clone(), |(_, label)| label.clone());
        let button = pop_up_button(
            "model-list",
            "Model",
            shown,
            true,
            s,
            self.handle("model-list", cx).as_ref(),
            &self.model_area,
        );
        let selected = choices.iter().position(|(value, _)| *value == picked);
        button
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                let items = choices.iter().map(|(_, label)| label.clone()).collect();
                let values: Vec<String> = choices.iter().map(|(value, _)| value.clone()).collect();
                let area = this.model_area.clone();
                this.open_menu(&area, items, selected, window, cx, move |panel, index| {
                    if let (Some(settings), Some(value)) = (panel.model_settings_mut(), values.get(index)) {
                        settings.pick_model(value);
                    }
                });
            }))
            .into_any_element()
    }
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.style;
        let page: AnyElement = match self.panel.page() {
            Some(Page::Settings) => self.settings_page(cx).into_any_element(),
            Some(Page::Model) => self.model_page(window, cx).into_any_element(),
            None => self.main(window, cx).into_any_element(),
        };
        // A page that went took the keyboard with it, or nothing had it yet.
        if !self.own.contains_focused(window, cx) {
            self.own.focus(window, cx);
        }
        div()
            .id("panel")
            .test_support()
            .track_focus(&self.own)
            .size_full()
            .flex()
            .flex_col()
            .bg(s.c.window)
            .text_color(s.c.label)
            .font_family(FONT)
            .text_size(px(s.m.body))
            .capture_key_down(cx.listener(Self::key_down))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_action(|_: &Minimize, window, _| window.minimize_window())
            .on_action(|_: &Zoom, window, _| window.zoom_window())
            .child(self.title_bar(cx))
            .child(self.camera_status(cx))
            .child(page)
    }
}

// Pieces.

/// The blue of the mark, which is the same in light and dark.
const BRAND: Hsla = Hsla {
    h: 0.627,
    s: 0.79,
    l: 0.54,
    a: 1.,
};

/// Fast local examples that work without a vision model.
const TRY: [&str; 2] = ["Open my latest note", "Fleet status"];

/// Back from the page in front: the settings close, and the model's go back where they were opened from.
fn go_back(panel: &mut Panel) {
    match panel.page() {
        Some(Page::Model) => panel.leave_model_settings(),
        Some(Page::Settings) => panel.back(),
        None => {}
    }
}

fn set(state: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut Context<PanelView>) {
    if state.read(cx).value() != value {
        let value = value.to_owned();
        state.update(cx, |state, cx| state.set_value(value, window, cx));
    }
}

fn held(modifiers: gpui_kit::Modifiers) -> Held {
    Held {
        ctrl: modifiers.control,
        alt: modifiers.alt,
        shift: modifiers.shift,
        meta: modifiers.platform,
    }
}

fn area_of(bounds: gpui_kit::Bounds<Pixels>) -> PictureArea {
    let number = |pixels: Pixels| f64::from(f32::from(pixels));
    PictureArea {
        left: number(bounds.origin.x),
        top: number(bounds.origin.y),
        width: number(bounds.size.width),
        height: number(bounds.size.height),
    }
}

/// The width of the names in a box of fields, so the fields line up.
const NAME_WIDTH: f32 = 64.;

/// A row of a box of fields: the name, then the control.
fn field_row(name: &'static str, control: impl IntoElement, s: Style) -> impl IntoElement {
    div()
        .min_h(px(s.m.control + 16.))
        .px(px(12.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(div().w(px(NAME_WIDTH)).flex_shrink_0().child(name))
        .child(div().flex_1().min_w_0().flex().child(control))
}

/// A few words under a field of the box, lined up with the field.
fn hint_under(hint: impl Into<SharedString>, s: Style) -> impl IntoElement {
    div()
        .pl(px(12. + NAME_WIDTH + 12.))
        .pr(px(12.))
        .pb(px(10.))
        .mt(px(-4.))
        .child(controls::note(hint, s.c.secondary, s))
}

/// A stop on the timeline, by what it marks.
#[derive(Debug, Clone, Copy)]
enum Node {
    /// A goal the person gave: a ring while it is worked on, filled once it is over.
    Goal { now: bool },
    /// Something done for it, in this colour: filled when it was carried out, a ring when it was
    /// only shown.
    Step { color: Hsla, done: bool },
    /// What is happening now.
    Now,
}

/// How far from a row's top its first line's middle is, where its stop goes.
fn middle(node: Node, s: Style) -> f32 {
    let line = (s.m.body * 1.3).round();
    match node {
        Node::Goal { .. } => GOAL_SPACE + line / 2.,
        _ => STEP_SPACE + line / 2.,
    }
}

/// Space over a goal, which starts something new, and over a step.
const GOAL_SPACE: f32 = 8.;
const STEP_SPACE: f32 = 3.;

/// The rail's width, and the line's.
const RAIL: f32 = 20.;
const RAIL_LINE: f32 = 2.;

/// How long one pulse of the stop being worked on takes, and how far its halo spreads, by its size.
const PULSE: Duration = Duration::from_millis(1400);
const PULSE_SPREAD: f32 = 2.6;

/// One row of the timeline: the rail, with its stop and the line through it, then the words.
/// `pulse`: the stop is what is being worked on now, and a halo grows from it and fades.
fn stop(node: Node, first: bool, last: bool, pulse: bool, words: impl IntoElement, s: Style) -> gpui_kit::Div {
    let c = s.c;
    let at = middle(node, s);
    let rail_color = c.secondary.opacity(0.35);
    let (size, mark) = match node {
        Node::Goal { now: true } => (14., div().border_2().border_color(c.accent)),
        Node::Goal { now: false } => (14., div().bg(c.accent)),
        Node::Step { color, done: true } => (8., div().bg(color)),
        Node::Step { color, done: false } => (8., div().border_1().border_color(color)),
        Node::Now => (10., div().border_2().border_color(c.accent)),
    };
    // The line stops at each stop's edge, so a ring is open in the middle.
    let x = px((RAIL - RAIL_LINE) / 2.);
    let mut rail = div().relative().w(px(RAIL)).flex_shrink_0();
    if !first {
        rail = rail.child(
            div()
                .absolute()
                .left(x)
                .top_0()
                .w(px(RAIL_LINE))
                .h(px(at - size / 2. - 2.))
                .bg(rail_color),
        );
    }
    if !last {
        rail = rail.child(
            div()
                .absolute()
                .left(x)
                .top(px(at + size / 2. + 2.))
                .bottom_0()
                .w(px(RAIL_LINE))
                .bg(rail_color),
        );
    }
    if pulse {
        let color = match node {
            Node::Step { color, .. } => color,
            _ => c.accent,
        };
        let halo = move |spread: f32| {
            let across = size * spread;
            div()
                .absolute()
                .left(px((RAIL - across) / 2.))
                .top(px(at - across / 2.))
                .size(px(across))
                .rounded_full()
                .bg(color)
        };
        // Kept still when the system asks for less movement.
        rail = rail.child(if s.reduce_motion {
            halo(1.8).opacity(0.25).into_any_element()
        } else {
            halo(1.)
                .with_animation("pulse", Animation::new(PULSE).repeat(), move |_, delta| {
                    let eased = 1. - (1. - delta).powi(2);
                    halo(1. + (PULSE_SPREAD - 1.) * eased).opacity(0.5 * (1. - eased))
                })
                .into_any_element()
        });
    }
    rail = rail.child(
        mark.absolute()
            .left(px((RAIL - size) / 2.))
            .top(px(at - size / 2.))
            .size(px(size))
            .rounded_full(),
    );
    let (space, indent) = match node {
        Node::Goal { .. } => (GOAL_SPACE, 4.),
        _ => (STEP_SPACE, 12.),
    };
    div().flex().child(rail).child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_start()
            .gap(px(10.))
            .pt(px(space))
            .pb(px(STEP_SPACE))
            .pl(px(indent))
            .text_size(px(s.m.body))
            .line_height(px((s.m.body * 1.3).round()))
            .child(words),
    )
}

/// What a row says to a screen reader, its stop, and its words. `now`: a goal that is being worked on.
fn entry_line(entry: &Entry, now: bool, s: Style) -> (String, Node, gpui_kit::AnyElement) {
    let c = s.c;
    match entry {
        Entry::Step(step) => {
            let spoken = is_spoken(&step.command);
            // Words for the person stand out: what it ended with, and what it asks.
            let color = match &step.command {
                Command::Done { .. } => c.success,
                Command::Ask { .. } => c.warning,
                _ => c.label,
            };
            let mark = match &step.command {
                Command::Done { .. } => c.success,
                Command::Ask { .. } => c.warning,
                _ => c.accent,
            };
            let title = step_title(&step.command);
            let place = step_place(step);
            let state = if spoken {
                ""
            } else if step.performed {
                "Done"
            } else {
                "Shown"
            };
            let label = [title.as_str(), place.as_str(), state]
                .iter()
                .filter(|part| !part.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            let title = div().min_w_0().flex_1().text_color(color).child(title);
            let mut row = div().flex().flex_1().min_w_0().gap(px(10.)).child(if spoken {
                title
            } else {
                title.overflow_hidden().whitespace_nowrap().text_ellipsis()
            });
            if !place.is_empty() {
                row = row.child(div().flex_shrink_0().text_size(px(s.m.small)).text_color(c.secondary).child(place));
            }
            let node = Node::Step {
                color: mark,
                done: step.performed || spoken,
            };
            (label, node, row.into_any_element())
        }
        Entry::Asked(text) => (
            text.clone(),
            Node::Step {
                color: c.warning,
                done: true,
            },
            div()
                .min_w_0()
                .flex_1()
                .text_color(c.warning)
                .child(text.clone())
                .into_any_element(),
        ),
        // The person's own words: what the steps under them are for.
        Entry::Said(text) => (
            text.clone(),
            Node::Goal { now },
            div()
                .min_w_0()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(text.clone())
                .into_any_element(),
        ),
        Entry::Draft(text) => (
            format!("Model: {text}"),
            Node::Step {
                color: c.tertiary,
                done: false,
            },
            div()
                .min_w_0()
                .flex_1()
                .text_color(c.secondary)
                .child(format!("Model: {text}"))
                .into_any_element(),
        ),
        Entry::AgentDraft {
            identity, text, stopped, ..
        } => (
            format!(
                "{identity}: {text}{}",
                if *stopped { " (reply stopped before it was posted)" } else { "" }
            ),
            Node::Step {
                color: c.tertiary,
                done: *stopped,
            },
            div()
                .min_w_0()
                .flex_1()
                .text_color(c.secondary)
                .child(format!(
                    "{identity}: {text}{}",
                    if *stopped { " (reply stopped before it was posted)" } else { "" }
                ))
                .into_any_element(),
        ),
        Entry::Spent(text) => (
            text.clone(),
            Node::Step {
                color: c.tertiary,
                done: true,
            },
            div()
                .min_w_0()
                .flex_1()
                .text_size(px(s.m.small))
                .text_color(c.secondary)
                .child(text.clone())
                .into_any_element(),
        ),
        Entry::Note { text, about } => {
            let mut words = div()
                .min_w_0()
                .flex_1()
                .text_color(c.secondary)
                .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(text.clone()));
            let mut label = text.clone();
            if let Some(about) = about {
                label = format!("{label}. {about}");
                words = words.child(
                    div()
                        .text_size(px(s.m.small))
                        .line_height(px(s.m.small + 4.))
                        .text_color(c.tertiary)
                        .child(about.clone()),
                );
            }
            (
                label,
                Node::Step {
                    color: c.tertiary,
                    done: true,
                },
                words.into_any_element(),
            )
        }
    }
}

/// Where the last step pointed, marked on the picture. It lands again at each new place.
fn aim_mark(aim: Spot, s: Style) -> impl IntoElement {
    let left = gpui_kit::relative(aim.x as f32);
    let top = gpui_kit::relative(aim.y as f32);
    div().absolute().left(left).top(top).child(
        div()
            .absolute()
            .left(px(-7.))
            .top(px(-7.))
            .size(px(14.))
            .rounded_full()
            .border_2()
            .border_color(Hsla::white())
            .bg(s.c.accent)
            .shadow(vec![BoxShadow::new(px(0.), px(1.), Hsla::black().opacity(0.3)).blur_radius(px(3.))])
            .with_animation(
                SharedString::from(format!("aim-{}-{}", aim.x, aim.y)),
                Animation::new(Duration::from_millis(if s.reduce_motion { 1 } else { 360 })),
                |mark, delta| mark.opacity(delta),
            ),
    )
}

/// What the microphone hears, as bars that move from right to left: the newest is at the right.
fn waveform(levels: &VecDeque<f32>, s: Style) -> impl IntoElement {
    let quiet = LEVELS.saturating_sub(levels.len());
    let bars = std::iter::repeat_n(0., quiet).chain(levels.iter().copied());
    let mut row = div()
        .id("waveform")
        .test_support()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(1.))
        .h(px(20.));
    for level in bars {
        row = row.child(div().w(px(2.)).h(px(2. + level * 18.)).rounded(px(1.)).bg(s.c.accent));
    }
    row
}
