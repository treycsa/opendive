//! The panel as drawn, in a headless window on the fake computer: every page drawn, every control
//! pressed by its place on the page, and every control named for assistive technology.
//!
//! The panel's own tests say what each press does; these say that the drawing gets each press to it,
//! that every state of the panel draws without failing, and that nothing on it is left unnamed.

use std::rc::Rc;

use gpui_kit::base::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{AppContext, ElementId, Entity, Role, TestAppContext, WindowHandle, px, size};
use opendive_core::Mode;
use opendive_native::desktop::{Desktop, Opening, Progress};
use opendive_native::fakes::{FakeDesktop, step};
use opendive_native::model_settings::PROVIDERS;
use opendive_native::panel::{Offer, Page, Panel, Voice};
use opendive_native::ui::panel_view::PanelView;

struct Shown {
    window: WindowHandle<Root>,
    view: Entity<PanelView>,
    desktop: Rc<FakeDesktop>,
}

/// The panel on `desktop`, in a window of the usual size.
fn show(desktop: FakeDesktop, cx: &mut TestAppContext) -> Shown {
    show_at(desktop, 400., 560., cx)
}

fn show_at(desktop: FakeDesktop, width: f32, height: f32, cx: &mut TestAppContext) -> Shown {
    cx.update(gpui_kit::init);
    let desktop = Rc::new(desktop);
    let shared: Rc<dyn Desktop> = desktop.clone();
    let mut content = None;
    let window = cx.open_window(size(px(width), px(height)), |window, cx| {
        let view = cx.new(|cx| PanelView::new(Panel::new(shared, cfg!(target_os = "macos")), Rc::default(), window, cx));
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    let shown = Shown {
        window,
        view: content.expect("the window ran its builder"),
        desktop,
    };
    shown.settle(cx);
    shown
}

impl Shown {
    /// Gives the view everything the computer answered, as the shell does, and draws.
    fn settle(&self, cx: &mut TestAppContext) {
        while let Some(message) = self.desktop.next_message() {
            cx.update_window(self.window.into(), |_, window, cx| {
                self.view.update(cx, |view, cx| view.receive(message, window, cx))
            })
            .unwrap();
        }
        cx.run_until_parked();
        cx.update_window(self.window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn click(&self, id: impl Into<ElementId>, cx: &mut TestAppContext) {
        let id = id.into();
        cx.update_window(self.window.into(), |_, window, cx| window.click(id, cx)).unwrap();
        self.settle(cx);
    }

    fn press(&self, key: &str, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, window, cx| window.press(key, cx)).unwrap();
        self.settle(cx);
    }

    fn write(&self, text: &str, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, window, cx| window.input(text, cx))
            .unwrap();
        self.settle(cx);
    }

    /// Does something to the panel directly, to come to a state the test is about.
    fn act(&self, cx: &mut TestAppContext, act: impl FnOnce(&mut Panel)) {
        cx.update_window(self.window.into(), |_, window, cx| {
            self.view.update(cx, |view, cx| view.act(window, cx, act))
        })
        .unwrap();
        self.settle(cx);
    }

    fn tell(&self, progress: Progress, cx: &mut TestAppContext) {
        self.desktop.tell(progress);
        self.settle(cx);
    }

    fn read<T>(&self, cx: &mut TestAppContext, read: impl FnOnce(&Panel) -> T) -> T {
        self.view.read_with(cx, |view, _| read(view.panel()))
    }

    fn has(&self, id: impl Into<ElementId>, cx: &mut TestAppContext) -> bool {
        let id = id.into();
        cx.update_window(self.window.into(), |_, window, _| window.try_find(id).is_some())
            .unwrap()
    }

    /// The names of everything on the page with this role.
    fn named(&self, role: Role, cx: &mut TestAppContext) -> Vec<String> {
        cx.update_window(self.window.into(), |_, window, _| {
            window
                .find_all_by_role(role)
                .iter()
                .map(|element| element.label().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap()
    }

    fn requests(&self) -> Vec<String> {
        self.desktop.requests.borrow().clone()
    }
}

/// Every button, link and choice has a name a screen reader can say.
fn assert_all_named(shown: &Shown, cx: &mut TestAppContext) {
    for role in [
        Role::Button,
        Role::Link,
        Role::RadioButton,
        Role::ComboBox,
        Role::TextInput,
        Role::PasswordInput,
        Role::ListItem,
    ] {
        for name in shown.named(role, cx) {
            assert!(!name.trim().is_empty(), "a {role:?} has no name");
        }
    }
}

#[gpui_kit::test]
fn the_main_page_names_each_control(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);

    assert_eq!(shown.read(cx, Panel::page), None);
    let buttons = shown.named(Role::Button, cx);
    for name in ["Listening · \\ mutes", "Run"] {
        assert!(buttons.iter().any(|button| button == name), "{name} in {buttons:?}");
    }
    assert_eq!(shown.named(Role::RadioGroup, cx), ["Mode"]);
    assert_eq!(shown.named(Role::RadioButton, cx), ["Dry-run", "Drive"]);
    assert!(shown.named(Role::TextInput, cx).contains(&"Command".to_owned()));
    assert_all_named(&shown, cx);
}

#[gpui_kit::test]
fn something_to_try_is_written_in_the_box_and_goes_once_a_goal_is_sent(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    assert!(shown.has(("try", 0_usize), cx));

    shown.click(("try", 0_usize), cx);
    let line = shown.read(cx, |panel| panel.line().to_owned());
    assert!(!line.is_empty());
    assert!(!shown.requests().iter().any(|request| request == "send"), "{:?}", shown.requests());

    shown.click("send", cx);
    assert!(!shown.has(("try", 0_usize), cx));
}

#[gpui_kit::test]
fn the_mode_is_changed_by_its_segment(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    assert_eq!(shown.read(cx, Panel::mode), Mode::DryRun);

    shown.click(("mode", 1_usize), cx);
    assert_eq!(shown.read(cx, Panel::mode), Mode::Drive);

    shown.click(("mode", 0_usize), cx);
    assert_eq!(shown.read(cx, Panel::mode), Mode::DryRun);
}

#[gpui_kit::test]
fn talk_closes_the_microphone_and_opens_it_again(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    assert_eq!(shown.read(cx, Panel::voice), Voice::Listening);

    shown.click("talk", cx);
    assert_eq!(shown.read(cx, Panel::voice), Voice::Off);
    assert!(shown.named(Role::Button, cx).contains(&"Unmute (\\)".to_owned()));

    shown.click("talk", cx);
    assert_eq!(shown.read(cx, Panel::voice), Voice::Listening);
    assert!(shown.named(Role::Button, cx).contains(&"Listening · \\ mutes".to_owned()));
    let heard: Vec<String> = shown
        .requests()
        .into_iter()
        .filter(|request| request == "listen" || request == "stopListening")
        .collect();
    assert_eq!(heard, ["listen", "stopListening", "listen"]);
}

#[gpui_kit::test]
fn control_space_is_the_microphone_anywhere_in_the_window(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    assert_eq!(shown.read(cx, Panel::voice), Voice::Listening);

    shown.press("ctrl-space", cx);
    assert_eq!(shown.read(cx, Panel::voice), Voice::Off);

    shown.press("ctrl-space", cx);
    assert_eq!(shown.read(cx, Panel::voice), Voice::Listening);
}

#[gpui_kit::test]
fn written_words_are_sent_with_return(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    shown.desktop.open(Opening::Box);
    shown.settle(cx);

    shown.write("click 10 20", cx);
    assert_eq!(shown.read(cx, |panel| panel.line().to_owned()), "click 10 20");
    shown.press("enter", cx);

    assert_eq!(shown.desktop.sent("send "), ["send click 10 20"]);
    assert_eq!(shown.read(cx, |panel| panel.line().to_owned()), "");
}

#[gpui_kit::test]
fn the_run_button_sends_what_is_written(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    shown.act(cx, |panel| panel.type_line("move 5 5"));

    shown.click("send", cx);

    assert_eq!(shown.desktop.sent("send "), ["send move 5 5"]);
}

#[gpui_kit::test]
fn the_model_opens_its_page_and_esc_comes_back(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);

    shown.click("model", cx);
    assert_eq!(shown.read(cx, Panel::page), Some(Page::Model));
    assert!(shown.named(Role::Heading, cx).contains(&"Model".to_owned()));
    assert!(shown.named(Role::Button, cx).contains(&"Back".to_owned()));
    assert_all_named(&shown, cx);

    shown.press("escape", cx);
    assert_eq!(shown.read(cx, Panel::page), None);
}

#[gpui_kit::test]
fn the_settings_open_the_model_and_back_goes_one_page_at_a_time(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    shown.desktop.open(Opening::Settings);
    shown.settle(cx);
    assert_eq!(shown.read(cx, Panel::page), Some(Page::Settings));
    assert_all_named(&shown, cx);

    shown.click("model-row", cx);
    assert_eq!(shown.read(cx, Panel::page), Some(Page::Model));

    shown.click("back", cx);
    assert_eq!(shown.read(cx, Panel::page), Some(Page::Settings));

    shown.press(if cfg!(target_os = "macos") { "cmd-[" } else { "alt-left" }, cx);
    assert_eq!(shown.read(cx, Panel::page), None);
}

#[gpui_kit::test]
fn the_shortcut_button_waits_for_keys_and_takes_them(cx: &mut TestAppContext) {
    // Tall enough for the whole settings page: the shortcut button is below the fold at the usual size.
    let shown = show_at(FakeDesktop::default(), 400., 2000., cx);
    shown.desktop.open(Opening::Settings);
    shown.settle(cx);

    shown.click("shortcut", cx);
    assert!(shown.named(Role::Button, cx).contains(&"Press keys".to_owned()));

    shown.press("ctrl-alt-k", cx);
    assert!(
        shown.requests().iter().any(|request| request.starts_with("setShortcut")),
        "{:?}",
        shown.requests()
    );
}

#[gpui_kit::test]
fn the_log_is_opened_from_the_settings(cx: &mut TestAppContext) {
    // Tall enough for the whole settings page: the log button is at the bottom, below the fold.
    let shown = show_at(FakeDesktop::default(), 400., 3000., cx);
    shown.desktop.open(Opening::Settings);
    shown.settle(cx);

    shown.click("open-logs", cx);

    assert!(shown.requests().contains(&"openLogs".to_owned()), "{:?}", shown.requests());
}

#[gpui_kit::test]
fn every_provider_draws_its_page(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    shown.click("model", cx);

    for (provider, label) in PROVIDERS {
        shown.act(cx, |panel| {
            if let Some(settings) = panel.model_settings_mut() {
                settings.choose_provider(provider);
            }
        });
        assert!(shown.has("provider", cx), "{label}");
        assert!(shown.named(Role::ComboBox, cx).contains(&"Provider".to_owned()), "{label}");
        assert_all_named(&shown, cx);
    }
}

#[gpui_kit::test]
fn a_pop_up_button_without_the_system_menu_changes_nothing(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    shown.click("model", cx);
    let before = shown.read(cx, |panel| panel.model_settings().map(|settings| settings.provider()));

    // A headless window has no system menu to open, so the press is told nothing was picked.
    shown.click("provider", cx);
    shown.click("model-list", cx);

    assert_eq!(
        shown.read(cx, |panel| panel.model_settings().map(|settings| settings.provider())),
        before
    );
    assert_eq!(shown.read(cx, Panel::page), Some(Page::Model));
}

#[gpui_kit::test]
fn a_key_is_written_and_saved_from_the_model_page(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    shown.click("model", cx);

    // The key is hidden as it is written, so it is a password field to a screen reader.
    assert!(shown.named(Role::PasswordInput, cx).contains(&"Key".to_owned()));
    shown.act(cx, |panel| {
        if let Some(settings) = panel.model_settings_mut() {
            settings.write_key("sk-test");
        }
    });
    assert!(shown.read(cx, |panel| panel.model_settings().is_some_and(|settings| settings.ready())));

    shown.click("save", cx);

    assert!(
        shown.requests().iter().any(|request| request.starts_with("saveSettings")),
        "{:?}",
        shown.requests()
    );
}

#[gpui_kit::test]
fn a_risky_step_is_answered_with_yes_or_no(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    shown.act(cx, |panel| panel.type_line("delete the old files"));
    shown.click("send", cx);
    shown.tell(Progress::Asking { turn: 1, esc: true }, cx);
    shown.tell(
        Progress::Approval {
            id: 3,
            question: "Delete 4 files?".to_owned(),
        },
        cx,
    );
    assert!(shown.has("yes", cx));
    assert!(shown.has("no", cx));

    shown.click("yes", cx);

    assert!(
        shown.requests().iter().any(|request| request.contains('3')),
        "{:?}",
        shown.requests()
    );
}

#[gpui_kit::test]
fn steps_are_listed_with_their_words(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    shown.act(cx, |panel| panel.type_line("open the settings"));
    shown.click("send", cx);
    shown.tell(Progress::Asking { turn: 1, esc: true }, cx);
    shown.tell(Progress::Step(step("click 10 20", false)), cx);
    shown.tell(
        Progress::Problem {
            line: "wave".to_owned(),
            message: "There is no such command.".to_owned(),
        },
        cx,
    );

    let items = shown.named(Role::ListItem, cx);
    assert!(items.len() >= 3, "{items:?}");
    assert!(items.iter().any(|item| item == "open the settings"), "{items:?}");
    assert_all_named(&shown, cx);

    shown.click("stop", cx);
    assert!(shown.requests().contains(&"stop".to_owned()), "{:?}", shown.requests());
}

#[gpui_kit::test]
fn the_picture_of_the_screen_draws_even_when_it_cannot_be_read(cx: &mut TestAppContext) {
    // The fake's picture is not a real JPEG: it must be drawn around, not fail.
    let shown = show(FakeDesktop::default(), cx);
    assert!(shown.has("screen", cx));

    if shown.has("look", cx) {
        shown.click("look", cx);
    }
    assert!(shown.has("screen", cx));
    if shown.has("look-again", cx) {
        shown.click("look-again", cx);
    }
    shown.click("screen", cx);
    assert!(shown.has("screen", cx));
}

#[gpui_kit::test]
fn the_voice_download_is_offered_and_its_progress_drawn(cx: &mut TestAppContext) {
    let desktop = FakeDesktop::default();
    desktop.no_voice.set(true);
    let shown = show(desktop, cx);

    shown.click("talk", cx);
    assert_eq!(shown.read(cx, Panel::offer), Some(Offer::Asked));

    shown.click("download", cx);
    shown.tell(Progress::Fetching(40), cx);
    assert_eq!(shown.read(cx, Panel::offer), Some(Offer::Fetching(40)));
    assert_eq!(shown.named(Role::ProgressIndicator, cx).len(), 1);

    shown.click("cancel", cx);
    assert!(shown.requests().contains(&"cancelVoice".to_owned()), "{:?}", shown.requests());
}

#[gpui_kit::test]
fn not_now_puts_the_voice_offer_away(cx: &mut TestAppContext) {
    let desktop = FakeDesktop::default();
    desktop.no_voice.set(true);
    let shown = show(desktop, cx);

    shown.click("talk", cx);
    shown.click("not-now", cx);

    assert_eq!(shown.read(cx, Panel::offer), None);
}

#[gpui_kit::test]
fn esc_on_the_main_page_leaves_it_as_it_is(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);

    shown.press("escape", cx);
    shown.press("cmd-[", cx);
    shown.press("alt-left", cx);

    assert_eq!(shown.read(cx, Panel::page), None);
}

#[gpui_kit::test]
fn every_page_draws_in_a_window_smaller_than_it_is_ever_made(cx: &mut TestAppContext) {
    let shown = show_at(FakeDesktop::default(), 120., 90., cx);
    shown.act(cx, |panel| {
        panel.type_line("a line much longer than the window is wide, to be cut short")
    });
    shown.desktop.open(Opening::Settings);
    shown.settle(cx);
    // Too small for the row to be in sight, so it is opened as the row would open it.
    shown.act(cx, Panel::open_model_from_settings);
    assert_eq!(shown.read(cx, Panel::page), Some(Page::Model));
}

#[gpui_kit::test]
fn a_page_that_opens_while_working_is_refused_without_failing(cx: &mut TestAppContext) {
    let shown = show(FakeDesktop::default(), cx);
    shown.act(cx, |panel| panel.type_line("open the settings"));
    shown.click("send", cx);

    shown.click("model", cx);
    shown.desktop.open(Opening::Settings);
    shown.settle(cx);

    assert_eq!(shown.read(cx, Panel::page), None);
}
