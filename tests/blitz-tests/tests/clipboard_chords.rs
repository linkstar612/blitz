//! polyvox R-PWF.4: the Windows clipboard chords over upstream's asynchronous
//! paste. A paste chord only asks the shell for the clipboard
//! (`ShellProvider::request_clipboard_text`); the shell sends the text back as
//! a `UiEventData::Paste`, which the focused text input takes, line breaks
//! turned into spaces when it is a single-line input.

use std::sync::{Arc, Mutex};

use blitz_test_harness::Harness;
use blitz_traits::events::{UiEvent, UiEventData};
use blitz_traits::shell::{ClipboardError, ShellProvider};
use keyboard_types::{Key, Modifiers};

#[cfg(target_os = "macos")]
const ACTION: Modifiers = Modifiers::META;
#[cfg(not(target_os = "macos"))]
const ACTION: Modifiers = Modifiers::CONTROL;

/// The clipboard text, and how many pastes were asked for and not yet sent.
#[derive(Default)]
struct Clipboard(Mutex<(Option<String>, usize)>);

impl ShellProvider for Clipboard {
    fn request_clipboard_text(&self) -> Result<(), ClipboardError> {
        self.0.lock().unwrap().1 += 1;
        Ok(())
    }
    fn set_clipboard_text(&self, text: String) -> Result<(), ClipboardError> {
        self.0.lock().unwrap().0 = Some(text);
        Ok(())
    }
}

impl Clipboard {
    fn set(&self, text: &str) {
        self.0.lock().unwrap().0 = Some(text.to_string());
    }

    fn pending(&self) -> usize {
        self.0.lock().unwrap().1
    }
}

fn with_clipboard(html: &str) -> (Harness, Arc<Clipboard>) {
    let mut harness = Harness::from_html(html);
    let clip = Arc::new(Clipboard::default());
    harness.base_mut().set_shell_provider(clip.clone());
    (harness, clip)
}

/// What the shell does with each paste request: read its clipboard and send
/// the text back to the document.
fn deliver(harness: &mut Harness, clip: &Clipboard) {
    let (text, pending) = {
        let mut state = clip.0.lock().unwrap();
        (state.0.clone(), std::mem::take(&mut state.1))
    };
    for _ in 0..pending {
        if let Some(text) = &text {
            harness.dispatch(UiEvent::untimed(UiEventData::Paste(text.clone())));
        }
    }
    harness.pump();
}

fn value(harness: &Harness) -> String {
    let input = harness.focused().unwrap();
    harness
        .base()
        .get_node(input)
        .unwrap()
        .element_data()
        .unwrap()
        .text_input_data()
        .unwrap()
        .editor
        .text()
        .to_string()
}

#[test]
fn paste_chords_ask_the_shell_and_the_text_lands_when_it_answers() {
    let (mut harness, clip) = with_clipboard("<html><body><input autofocus></body></html>");
    clip.set("PASTE");

    // Caps Lock: the letter arrives upper-case and is still a paste.
    harness.press_with(Key::Character("V".into()), ACTION);
    assert_eq!(clip.pending(), 1, "Ctrl+V with Caps Lock asks for a paste");
    assert_eq!(
        value(&harness),
        "",
        "nothing lands before the shell answers"
    );
    deliver(&mut harness, &clip);
    assert_eq!(value(&harness), "PASTE");

    // Ctrl+Shift+V (paste and match style) pastes too.
    harness.press_with(Key::Character("V".into()), ACTION | Modifiers::SHIFT);
    assert_eq!(clip.pending(), 1, "Ctrl+Shift+V asks for a paste");
    deliver(&mut harness, &clip);
    assert_eq!(value(&harness), "PASTEPASTE");
}

#[cfg(not(target_os = "macos"))]
#[test]
fn shift_insert_asks_for_a_paste() {
    let (mut harness, clip) = with_clipboard("<html><body><input autofocus></body></html>");
    clip.set("PASTE");
    harness.press_with(
        Key::Named(keyboard_types::NamedKey::Insert),
        Modifiers::SHIFT,
    );
    assert_eq!(clip.pending(), 1);
    deliver(&mut harness, &clip);
    assert_eq!(value(&harness), "PASTE");
}

#[test]
fn ctrl_shift_c_and_ctrl_shift_x_bind_nothing() {
    let (mut harness, clip) =
        with_clipboard(r#"<html><body><input autofocus value="alpha"></body></html>"#);
    clip.set("SENTINEL");
    harness.press_with(Key::Character("a".into()), ACTION);
    harness.press_with(Key::Character("C".into()), ACTION | Modifiers::SHIFT);
    harness.press_with(Key::Character("X".into()), ACTION | Modifiers::SHIFT);
    assert_eq!(clip.0.lock().unwrap().0.as_deref(), Some("SENTINEL"));
    assert_eq!(value(&harness), "alpha");
    assert_eq!(clip.pending(), 0);
}

#[test]
fn a_single_line_paste_turns_line_breaks_into_spaces() {
    let (mut harness, clip) = with_clipboard("<html><body><input autofocus></body></html>");
    clip.set("a\r\nb");
    harness.press_with(Key::Character("v".into()), ACTION);
    deliver(&mut harness, &clip);
    assert_eq!(value(&harness), "a b");

    let (mut harness, clip) =
        with_clipboard("<html><body><textarea autofocus></textarea></body></html>");
    clip.set("a\nb");
    harness.press_with(Key::Character("v".into()), ACTION);
    deliver(&mut harness, &clip);
    assert_eq!(value(&harness), "a\nb", "a textarea keeps its line breaks");
}
