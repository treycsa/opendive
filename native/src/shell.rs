//! The app as it runs: the panel, the overlay and the tray icon, and the one place where what the
//! computer says is sent on to them. Nothing is decided here: it only joins them.

use std::cell::Cell;
use std::rc::Rc;

use futures::StreamExt;
use gpui_kit::component::TitleBar;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, Task, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, px, size,
};

use crate::companion::Companion;
use crate::desktop::{Desktop, Message, Opening};
use crate::hotkeys::{MAC, Pressed};
use crate::panel::Panel;
use crate::place::{JUST_LEFT, Next, next};
use crate::system::{Choice, Folders, Signal, Signals, SystemDesktop, start_log};
use crate::tray::TrayMenu;
use crate::ui::assets::Assets;
use crate::ui::menus;
use crate::ui::overlay_view::OverlayView;
use crate::ui::panel_view::{Left, PanelView};
use crate::ui::theme::FONT;

/// Set to `1` to let the overlay show in screenshots and recordings, to make a picture of it.
const SHOW_IN_CAPTURES: &str = "OPENDIVE_OVERLAY_IN_CAPTURES";

/// Runs the app until it is closed.
pub fn run() {
    // With no setup saved in the app, the keys of the model come from a `.env` file, here or in a
    // folder above. None is fine: they may already be in the environment, and a goal says so when
    // they are missing.
    let _ = dotenvy::dotenv();
    let folders = Folders::of_this_person();
    start_log(&folders);
    let (signals, receiver) = Signals::new();

    let reopened = signals.clone();
    let application = gpui_kit::application().with_assets(Assets);
    // The icon in the Dock brings a hidden panel back.
    application.on_reopen(move |_| reopened.send(Signal::Choose(Choice::Show)));
    application.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        let theme = gpui_kit::component::Theme::global_mut(cx);
        theme.font_family = FONT.into();
        theme.mono_font_family = FONT.into();
        gpui_kit::component::Theme::sync_system_appearance(None, cx);

        menus::start(&signals, cx);
        let desktop = Rc::new(SystemDesktop::new(folders, signals.clone()));
        let tray = TrayMenu::open(&signals);
        let overlay = open_overlay(cx);
        let left: Left = Rc::default();
        let shared: Rc<dyn Desktop> = desktop.clone();
        let panel = Panel::new(shared, MAC);
        let opening = gpui_kit::open_window(panel_options(cx), cx, {
            let left = left.clone();
            move |window, cx| cx.new(|cx| PanelView::new(panel, left, window, cx))
        });
        cx.spawn(async move |cx| {
            let Ok((window, view)) = opening.await else {
                return;
            };
            // A window that is not there is no reason not to start: the pointer is only not drawn.
            let overlay = match overlay {
                Some(opening) => opening.await.ok(),
                None => None,
            };
            let mut app = Shell {
                desktop,
                tray,
                window,
                view,
                overlay,
                left,
                raised: Cell::new(false),
            };
            let mut receiver = receiver;
            while let Some(signal) = receiver.next().await {
                if !app.take(signal, cx) {
                    break;
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

/// The panel: a window that draws its own top edge, with the system's buttons in it, and can be
/// made larger from any edge, down to the size it opens at less a little.
fn panel_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(420.), px(600.)), cx))),
        window_min_size: Some(size(px(360.), px(460.))),
        titlebar: Some(TitlebarOptions {
            // The taskbar and the list of windows name it by this.
            title: Some("opendive".into()),
            ..TitleBar::title_bar_options()
        }),
        is_resizable: true,
        is_minimizable: true,
        focus: true,
        show: true,
        window_background: WindowBackgroundAppearance::Opaque,
        ..TitleBar::window_options()
    }
}

/// The overlay: see-through, over the whole main display, above every window. Clicks pass through
/// it, it never takes the keyboard, and it is left out of pictures of the screen, so a model never
/// sees it.
fn open_overlay(cx: &mut App) -> Option<Task<anyhow::Result<WindowHandle<OverlayView>>>> {
    let display = cx.primary_display()?;
    let bounds = display.bounds();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(bounds.origin, bounds.size))),
        titlebar: None,
        kind: WindowKind::PopUp,
        focus: false,
        show: true,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(display.id()),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let in_captures = std::env::var(SHOW_IN_CAPTURES).is_ok_and(|value| value == "1");
    cx.open_window(options, move |window, cx| {
        opendive_window::cover_screen(window);
        opendive_window::pass_clicks_through(window);
        opendive_window::keep_above(window);
        if !in_captures {
            opendive_window::keep_out_of_pictures(window);
        }
        cx.new(|_| OverlayView::new(Companion::default()))
    })
    .into()
}

struct Shell {
    desktop: Rc<SystemDesktop>,
    tray: Option<TrayMenu>,
    window: AnyWindowHandle,
    view: Entity<PanelView>,
    overlay: Option<WindowHandle<OverlayView>>,
    left: Left,
    /// The panel was brought to the front without the keyboard, and not hidden since.
    raised: Cell<bool>,
}

impl Shell {
    /// Takes one signal. False once the app is to end.
    fn take(&mut self, signal: Signal, cx: &mut AsyncApp) -> bool {
        match signal {
            Signal::Panel(message) => {
                match &message {
                    Message::Sent(_) => self.desktop.ended(),
                    Message::Newer(Some(newer)) => {
                        let newer = newer.clone();
                        cx.update(|cx| menus::set(Some(&newer), cx));
                    }
                    _ => {}
                }
                self.tell(message, cx);
            }
            Signal::Recording(id, message) => {
                if self.desktop.current_recording(id) {
                    self.tell(message, cx);
                }
            }
            Signal::Step(step) => {
                if let Some(overlay) = self.overlay {
                    let _ = overlay.update(cx, |view, _, cx| view.step(step, cx));
                }
            }
            Signal::Call => {
                // A hidden panel has no button to call with, and is shown.
                let _ = self.window.update(cx, |_, window, _| {
                    if !opendive_window::is_shown(window) {
                        opendive_window::raise(window);
                    }
                    opendive_window::call_attention(window);
                });
            }
            Signal::Raise => self.raise(cx),
            Signal::Working(working) => {
                if let Some(tray) = &self.tray {
                    tray.working(working);
                }
            }
            Signal::Key(Pressed::Stop) | Signal::Choose(Choice::Stop) => {
                self.desktop.ask_to_stop();
                self.desktop.stop_speaking();
            }
            Signal::Key(Pressed::Summon) => self.toggle(false, cx),
            Signal::Key(Pressed::Mute) => {
                let view = self.view.clone();
                let _ = self
                    .window
                    .update(cx, |_, window, cx| view.update(cx, |view, cx| view.toggle_mute(window, cx)));
            }
            Signal::Key(Pressed::TalkDown) if self.desktop.holding_talk() => {}
            Signal::Key(Pressed::TalkUp) if !self.desktop.holding_talk() => {}
            Signal::Key(Pressed::TalkDown) => {
                self.show(cx);
                self.tell(Message::Progress(crate::desktop::Progress::PushToTalkDown), cx);
                self.desktop.push_to_talk_down();
            }
            Signal::Key(Pressed::TalkUp) => {
                self.tell(Message::Progress(crate::desktop::Progress::PushToTalkUp), cx);
                self.desktop.push_to_talk_up();
            }
            Signal::Choose(Choice::Toggle) => {
                let just_left = self.left.get().is_some_and(|left| left.elapsed() < JUST_LEFT);
                self.toggle(just_left, cx);
            }
            Signal::Choose(Choice::Show) => self.show(cx),
            Signal::Choose(Choice::Settings) => {
                self.show(cx);
                self.tell(Message::Opened(Opening::Settings), cx);
            }
            Signal::Choose(Choice::Update) => {
                let view = self.view.clone();
                let _ = self
                    .window
                    .update(cx, |_, window, cx| view.update(cx, |view, cx| view.get_update(window, cx)));
            }
            Signal::Minimize => {
                let _ = self.window.update(cx, |_, window, _| window.minimize_window());
            }
            Signal::Choose(Choice::Quit) | Signal::Close => return false,
        }
        true
    }

    fn tell(&self, message: Message, cx: &mut AsyncApp) {
        let view = self.view.clone();
        let _ = self
            .window
            .update(cx, |_, window, cx| view.update(cx, |view, cx| view.receive(message, window, cx)));
    }

    /// The shortcut or the tray icon: hides the panel when it is the window in front, or else shows it.
    fn toggle(&self, just_left: bool, cx: &mut AsyncApp) {
        let state = self.window.update(cx, |_, window, _| {
            let shown = opendive_window::is_shown(window);
            (shown, shown && (just_left || window.is_window_active()))
        });
        let Ok((shown, focused)) = state else { return };
        let raised = shown && self.raised.get();
        match next(focused, raised, self.desktop.working()) {
            Next::Hide => {
                self.raised.set(false);
                let _ = self.window.update(cx, |_, window, _| opendive_window::hide(window));
            }
            Next::Focus | Next::Raise => self.show(cx),
        }
    }

    /// Brings the panel to the front, with the cursor in the box unless a goal is worked on.
    fn show(&self, cx: &mut AsyncApp) {
        if self.desktop.working() {
            return self.raise(cx);
        }
        let _ = self.window.update(cx, |_, window, _| opendive_window::show(window));
        self.tell(Message::Opened(Opening::Box), cx);
    }

    /// Brings the panel in front of every window, without taking the keyboard.
    fn raise(&self, cx: &mut AsyncApp) {
        self.raised.set(true);
        let _ = self.window.update(cx, |_, window, _| opendive_window::raise(window));
    }
}
