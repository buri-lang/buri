//! **A press copies plain text and hears whether it worked
//! (buri-lang/buri#676).**
//!
//! Each test builds [`PAGE`], a "Copy" button beside the text `hello` and a
//! line saying what the write answered, and presses it in happy-dom. The
//! harness refuses a clipboard write that comes outside a press, as a browser
//! does, so a copy that lands was asked for during the press.

use super::pages::{drive, drive_from};

const PAGE: &str = r#"from "platform/effect" import { Allocator, Ui };
from "ui/node" import * as ui;
from "ui/signal" import { signal };
from "web" import { WebHost };
from "web/clipboard" import * as clipboard;
from "web/clipboard" import { Clipboard };

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Ui: host.ui,
        Clipboard: host.clipboard,
    };
    let said = signal(ctx, "");
    ui.mount(
        ctx,
        ui.stack({
            styles: [.Layout(.Column)],
            children: [
                ui.text({ content: .Const("hello") }),
                ui.button({
                    label: .Const("Copy"),
                    styles: [],
                    onPress: .Some(fn(c) => {
                        let outcome = match (clipboard.writeText(c, "hello")) {
                            .Ok(()) => "Copied",
                            .Err(.Denied) => "Denied, copy it by hand",
                            .Err(.Unsupported) => "No clipboard, copy it by hand",
                        };
                        said.set(c, outcome)
                    }),
                }),
                ui.text({ content: .Cell(said) }),
            ],
        }),
        [],
    )
}
"#;

/// Presses "Copy", then prints what the page says and what the clipboard holds.
const PRESS: &str = r#"
labelled("Copy").click();
for (let i = 0; i < 20; i++) await new Promise((done) => setTimeout(done, 0));
const held = navigator.clipboard ? await navigator.clipboard.readText() : "nothing";
console.log(`${body.textContent.replace("helloCopy", "")} / ${held || "empty"}`);
"#;

#[test]
fn a_press_copies_the_text_and_says_so() {
    let printed = drive("clipboard-copied", PAGE, PRESS);
    assert_eq!(printed, "Copied / hello\n");
}

#[test]
fn a_refused_write_offers_copying_by_hand() {
    let printed = drive(
        "clipboard-denied",
        PAGE,
        &format!(
            "navigator.clipboard.writeText = () =>
  Promise.reject(new DOMException(\"Write permission denied.\", \"NotAllowedError\"));
{PRESS}"
        ),
    );
    assert_eq!(printed, "Denied, copy it by hand / empty\n");
}

#[test]
fn a_browser_without_a_clipboard_offers_copying_by_hand() {
    let printed = drive_from(
        "clipboard-unsupported",
        PAGE,
        "Object.defineProperty(navigator, \"clipboard\", { value: undefined, configurable: true });",
        PRESS,
    );
    assert_eq!(printed, "No clipboard, copy it by hand / nothing\n");
}
