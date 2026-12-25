//! Types into the real window: keys, library and edit rules together.

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use gpui_component::input::{Redo, Undo};
use seton_core::{AppPaths, Core, CoreOptions};

use crate::actions::bind_default_keys;
use crate::bridge::CoreHandle;
use crate::shell::SetonShell;
use crate::state::workspace::Workspace;
use crate::theme::SetonTheme;

struct App {
    shell: Entity<SetonShell>,
    cx: VisualTestContext,
    _dir: tempfile::TempDir,
}

impl App {
    fn open(cx: &mut TestAppContext) -> Self {
        let dir = tempfile::tempdir().unwrap();
        cx.executor().allow_parking();
        let options = CoreOptions {
            start_url_worker: false,
        };
        let (core, _events) =
            Core::start_with_options(AppPaths::from_root(dir.path()), options).unwrap();
        cx.update(|cx| {
            gpui_component::init(cx);
            bind_default_keys(cx);
            cx.set_global(CoreHandle(core));
        });
        let workspace = cx.new(Workspace::new);
        let (shell, cx) = cx.add_window_view(|window, cx| {
            SetonTheme::install(window, cx);
            SetonShell::new(workspace, window, cx)
        });
        Self {
            shell,
            cx: cx.clone(),
            _dir: dir,
        }
    }

    fn keys(&mut self, keys: &str) {
        let secondary = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        self.cx
            .simulate_keystrokes(&keys.replace("secondary", secondary));
    }

    fn write(&mut self, text: &str) {
        self.cx.simulate_input(text);
    }

    /// Replaces the note and puts the caret or selection at the `|` marks.
    fn note(&mut self, marked: &str) {
        let start = marked.find('|').unwrap();
        let body = marked.replacen('|', "", 1);
        let end = body.find('|').unwrap_or(start);
        let body = body.replacen('|', "", 1);
        let input = self.cx.read(|cx| self.shell.read(cx).editor_input.clone());
        let draft = self.cx.read(|cx| self.shell.read(cx).draft(cx));
        self.cx.update(|window, cx| {
            draft.update(cx, |draft, cx| draft.set_body(body.clone(), cx));
            input.update(cx, |input, cx| input.set_value(body, window, cx))
        });
        self.cx.run_until_parked();
        self.cx
            .update(|_, cx| input.update(cx, |input, cx| input.set_selected_range(start..end, cx)));
        self.cx.run_until_parked();
    }

    /// The note with `|` at the caret, after checking the draft agrees.
    fn text(&mut self) -> String {
        self.cx.run_until_parked();
        self.cx.read(|cx| {
            let shell = self.shell.read(cx);
            let input = shell.editor_input.read(cx);
            let mut text = input.value().to_string();
            assert_eq!(shell.draft(cx).read(cx).body(), text, "draft out of sync");
            let range = input.selected_range();
            if !range.is_empty() {
                text.insert(range.end, '|');
            }
            text.insert(range.start, '|');
            text
        })
    }

    /// What is on screen: the text without hidden symbols.
    fn seen(&mut self) -> String {
        self.cx.run_until_parked();
        self.cx.read(|cx| {
            let input = self.shell.read(cx).editor_input.read(cx);
            let text = input.value();
            let (mut out, mut at) = (String::new(), 0);
            for span in input.tokens() {
                out.push_str(&text[at..span.range().start]);
                out.push_str(&span.token().label().replace('\u{200b}', ""));
                at = span.range().end;
            }
            out + &text[at..]
        })
    }
}

#[gpui::test]
fn typing_shows_the_note_formatted(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.write("un ");
    app.keys("secondary-b");
    assert_eq!(app.seen(), "un ");
    app.write("gran día");
    assert_eq!(app.seen(), "un gran día");
    app.keys("secondary-b");
    app.write(" más");
    assert_eq!(app.text(), "un **gran día** más|");
    app.keys("enter");
    app.write("- uno");
    app.keys("enter");
    app.write("dos");
    app.keys("enter enter");
    app.write("fin");
    assert_eq!(app.text(), "un **gran día** más\n- uno\n- dos\n\nfin|");
    assert_eq!(app.seen(), "un gran día más\n•uno\n•dos\n\nfin");
}

#[gpui::test]
fn spaces_typed_in_a_style_never_show_its_symbols(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.keys("secondary-b secondary-i");
    for (key, seen) in [("a", "a"), (" ", "a "), ("b", "a b"), (" ", "a b ")] {
        app.write(key);
        assert_eq!(app.seen(), seen);
    }
    app.keys("secondary-i");
    app.write("c");
    assert_eq!(app.seen(), "a b c");
    app.keys("secondary-b");
    app.keys("home");
    assert_eq!(app.seen(), "a b c");
}

#[gpui::test]
fn deleting_and_undoing_around_hidden_symbols(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.note("ab **cd**|");
    app.keys("backspace");
    assert_eq!(app.text(), "ab **c|**");
    app.keys("backspace");
    assert_eq!(app.text(), "ab |");
    app.cx.dispatch_action(Undo);
    app.cx.dispatch_action(Undo);
    assert_eq!(app.text().replace('|', ""), "ab **cd**");
    assert_eq!(app.seen(), "ab cd");
    app.cx.dispatch_action(Redo);
    app.cx.dispatch_action(Redo);
    assert_eq!(app.text().replace('|', ""), "ab ");

    app.note("a **|cd|** e");
    app.write("x");
    assert_eq!(app.text(), "a **x|** e");
    app.note("uno **dos tres|**");
    app.keys("secondary-backspace");
    assert_eq!(app.text(), "uno **dos |**");
    assert_eq!(app.seen(), "uno dos ");
}

#[gpui::test]
fn moving_the_caret_skips_hidden_symbols(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.note("ab **cd** |ef");
    app.keys("left");
    assert_eq!(app.text(), "ab **cd|** ef");
    app.keys("left left");
    assert_eq!(app.text(), "ab |**cd** ef");
    app.keys("right");
    assert_eq!(app.text(), "ab **c|d** ef");
    app.note("- u|no");
    app.keys("home");
    app.write("x");
    assert_eq!(app.text(), "- x|uno");
    app.note("a\n- |b");
    app.keys("left");
    assert_eq!(app.text(), "a|\n- b");
    app.note("a **cd|** e");
    app.keys("shift-left shift-left");
    assert_eq!(app.text(), "a |**cd|** e");
    app.keys("secondary-c end secondary-v");
    assert_eq!(app.text(), "a **cd** e**cd**|");
}

#[gpui::test]
fn lists_nest_and_unnest(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.note("- a\n- |b");
    app.keys("tab");
    assert_eq!(app.text(), "- a\n  - |b");
    app.keys("shift-tab");
    assert_eq!(app.text(), "- a\n- |b");
    app.keys("backspace");
    assert_eq!(app.text(), "- a\n|b");
}

#[gpui::test]
fn leaving_an_unused_style_removes_it(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.note("ab |");
    app.keys("secondary-b left");
    assert_eq!(app.text().replace('|', ""), "ab ");
    app.note("ab |");
    app.keys("secondary-b");
    app.write("c ");
    app.keys("home");
    assert_eq!(app.text(), "|ab **c** ");
}

#[gpui::test]
fn links_open_while_the_caret_is_in_them(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.note("ve [la web](http://x.y) y `code`|");
    assert_eq!(app.seen(), "ve la web y `code`");
    app.keys("home");
    assert_eq!(app.seen(), "ve la web y code");
    app.keys("right right right");
    assert_eq!(app.seen(), "ve [la web](http://x.y) y code");
    app.keys("right right");
    app.write("X");
    assert_eq!(app.text(), "ve [lX|a web](http://x.y) y `code`");
    app.keys("secondary-a secondary-c");
    assert_eq!(app.seen(), "ve lXa web y code");
}

#[gpui::test]
fn code_and_headings_are_edited_as_they_look(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.write("```rust");
    app.keys("enter");
    app.write("- **a**");
    app.keys("enter");
    app.write("b");
    app.keys("enter");
    app.write("```");
    // Nothing in code is a list or bold.
    assert_eq!(app.text(), "```rust\n- **a**\nb\n```|");
    assert_eq!(app.seen(), "```rust\n- **a**\nb\n```");
    app.note("# Un **gran** día|");
    app.keys("home");
    app.write("A ");
    assert_eq!(app.text(), "# A |Un **gran** día");
    app.keys("end enter");
    app.write("x");
    assert_eq!(app.text(), "# A Un **gran** día\nx|");
}

#[gpui::test]
fn saved_notes_open_finished_and_enter_starts_writing(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.write("# Uno\n\nve `code`");
    app.keys("secondary-s");
    let draft = app.cx.read(|cx| app.shell.read(cx).draft(cx));
    let saved = |cx: &gpui::App| draft.read(cx).editing_note_id().map(str::to_string);
    for _ in 0..200 {
        app.cx.run_until_parked();
        if app.cx.read(saved).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let id = app.cx.read(saved).expect("saved");
    app.keys("secondary-n");
    assert_eq!(app.text(), "|");
    let shell = app.shell.clone();
    app.cx.update(|window, cx| {
        shell.update(cx, |shell, cx| shell.open_note(id, window, cx));
    });
    for _ in 0..200 {
        if app.text() != "|" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // No caret yet, so nothing shows its source.
    assert_eq!(app.seen(), "Uno\n\nve code");
    app.write("x");
    assert_eq!(app.text().replace('|', ""), "# Uno\n\nve `code`");
    app.keys("enter end");
    app.write("x");
    assert!(app.text().contains('x'));
}

#[gpui::test]
fn long_notes_look_like_short_ones(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    let part = "Año **negro *y* más**, `code` $x^2$\n- [ ] uno\n> dos ~~tres~~\n\n";
    let seen = {
        app.note(&format!("{part}|"));
        app.seen()
    };
    app.note(&format!("{}|", part.repeat(200)));
    assert_eq!(app.seen(), seen.repeat(200));
    // Typing, deleting and formatting keep it so.
    app.note(&format!("{}|{}", part.repeat(100), part.repeat(100)));
    app.write("ab");
    app.keys("backspace");
    assert_eq!(
        app.seen(),
        format!("{}a{}", seen.repeat(100), seen.repeat(100))
    );
}
