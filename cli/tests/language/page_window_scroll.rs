//! **A page follows how far the window is scrolled (buri-lang/buri#673).**
//!
//! The document scrolls, not an element of it, so a long page reads the
//! window's offset through `web.scrollOffset` rather than an `onScroll` on a
//! nested scroll container. Each test builds [`PAGE`] and drives happy-dom's
//! window: a line saying the offset, and a "Back to top" button shown past
//! 400 pixels down.

use super::pages::{drive, drive_from};

/// A page taller than the window, saying where it's scrolled, with a "Back to
/// top" button shown below 400 pixels and a route link at its foot.
const PAGE: &str = r#"from "core/str" import * as str;
from "platform/effect" import { Allocator, Location, Ui };
from "ui/node" import * as ui;
from "ui/web" import * as web;
from "web" import { WebHost };

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Ui: host.ui,
        Location: host.location,
    };
    let offset = web.scrollOffset(ctx);
    ui.mount(
        ctx,
        ui.stack({
            styles: [.Layout(.Column)],
            children: [
                ui.text({
                    content: .Computed(fn(scope) => {
                        let at = offset.read(scope);
                        str.format(scope, "at ${at.x} ${at.y}")
                    }),
                }),
                ui.choose(
                    .Computed(fn(scope) => offset.read(scope).y > 400.0),
                    ui.button({
                        label: .Const("Back to top"),
                        styles: [],
                        onPress: .Some(fn(c) => web.scrollTo(c, 0.0, 0.0)),
                    }),
                    ui.empty(),
                ),
                ui.stack({ styles: [.Height(.Px(5000))], children: [] }),
                web.routeLink({
                    dest: .Const("/next"),
                    styles: [],
                    children: [ui.text({ content: .Const("Next") })],
                }),
            ],
        }),
        [],
    )
}
"#;

/// `settle()`, and `show()`, which prints the offset line and whether the
/// button is there.
const DRIVER: &str = r#"
const settle = async () => {
  for (let i = 0; i < 20; i++) await new Promise((done) => setTimeout(done, 0));
};
const show = () => {
  const button = labelled("Back to top") === null ? "no button" : "button";
  console.log(`${body.textContent.replace("Next", "").replace("Back to top", "")}, ${button}`);
};
"#;

#[test]
fn the_offset_follows_the_window_down_and_back_up() {
    let printed = drive(
        "window-scroll-follow",
        PAGE,
        &format!(
            "{DRIVER}
show();
scrollTo(0, 800);
await settle();
show();
scrollTo(10, 150);
await settle();
show();
"
        ),
    );
    assert_eq!(
        printed,
        "at 0.0 0.0, no button\nat 0.0 800.0, button\nat 10.0 150.0, no button\n"
    );
}

#[test]
fn a_page_opened_scrolled_starts_at_that_offset() {
    let printed = drive_from(
        "window-scroll-opened",
        PAGE,
        "scrollTo(0, 650);",
        &format!("{DRIVER}\nawait settle();\nshow();\n"),
    );
    assert_eq!(printed, "at 0.0 650.0, button\n");
}

#[test]
fn a_position_the_browser_restores_reaches_the_page() {
    let printed = drive(
        "window-scroll-restored",
        PAGE,
        &format!(
            "{DRIVER}
scrollTo(0, 900);
await settle();
document.querySelector(\"a\").click();
await settle();
show();
history.back();
await settle();
show();
"
        ),
    );
    assert_eq!(printed, "at 0.0 0.0, no button\nat 0.0 900.0, button\n");
}

#[test]
fn the_page_scrolling_itself_moves_the_offset() {
    let printed = drive(
        "window-scroll-itself",
        PAGE,
        &format!(
            "{DRIVER}
scrollTo(0, 700);
await settle();
labelled(\"Back to top\").click();
await settle();
show();
"
        ),
    );
    assert_eq!(printed, "at 0.0 0.0, no button\n");
}
