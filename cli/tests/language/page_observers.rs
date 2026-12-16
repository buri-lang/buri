//! **An element hears its own layout in a browser: its size, how much of it
//! the viewport shows, and where it is when asked.**
//!
//! `onResize` reports an element's bounds once it is laid out and each time
//! its size changes, `onVisible` reports whether the viewport shows at least a
//! share of it and each time that changes, and a `Measure` answers where the
//! element is at the moment it is read. Each test builds a page, drives it with
//! scrolls, presses and the browser's rendering step (`frame()`), and prints a
//! line the page writes from what its handlers heard.

use super::pages::drive;

/// A sidebar 200 pixels wide beside a drawing that takes the rest of the row,
/// and a button that widens the sidebar to 300. The drawing writes each width
/// it hears into the line below.
const RESIZE_PAGE: &str = r#"from "core/str" import * as str;
from "platform/effect" import { Allocator, Ui };
from "ui/node" import * as ui;
from "ui/shape" import * as shape;
from "ui/signal" import { signal };
from "web" import { WebHost };

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Ui: host.ui,
    };
    let wide = signal(ctx, false);
    let heard = signal(ctx, "");
    ui.mount(
        ctx,
        ui.stack({
            styles: [],
            children: [
                ui.stack({
                    styles: [.Layout(.Row), .Height(.Px(50))],
                    children: [
                        ui.stack({
                            styles: [.When(.Cell(wide), [.Width(.Px(300))], [.Width(.Px(200))])],
                            children: [],
                        }),
                        ui.drawing({
                            alt: .AccessibilityText("Sales"),
                            size: .Const((100.0, 10.0)),
                            styles: [.Grow(1), .Height(.Px(50))],
                            shapes: [shape.rect({ at: .Const((0.0, 0.0)), size: .Const((10.0, 10.0)) })],
                            onResize: .Some(fn(c, at) => {
                                heard.update(c, fn(was) => "${was}${at.width}x${at.height} ")
                            }),
                        }),
                    ],
                }),
                ui.button({
                    label: .Const("Widen"),
                    styles: [],
                    onPress: .Some(fn(c) => wide.set(c, true)),
                }),
                ui.text({ content: .Computed(fn(s) => str.format(s, "heard ${heard.get(s)}")) }),
            ],
        }),
        [],
    )
}
"#;

#[test]
fn a_drawing_hears_its_first_size_and_a_narrower_one_when_its_neighbour_grows() {
    let printed = drive(
        "observers-resize",
        RESIZE_PAGE,
        r#"
const heard = () => body.firstChild.lastChild.textContent;
frame();
console.log(heard());
frame();
console.log(heard());
labelled("Widen").click();
frame();
console.log(heard());
"#,
    );
    assert_eq!(
        printed,
        "heard 824.0x50.0 \nheard 824.0x50.0 \nheard 824.0x50.0 724.0x50.0 \n"
    );
}

/// A box 200 pixels tall below a gap 1000 pixels tall, in a long page. The box
/// writes whether at least half of it shows into the line at the top. One
/// button shortens the gap to 800 pixels, and one takes the box away.
const VISIBLE_PAGE: &str = r#"from "core/str" import * as str;
from "platform/effect" import { Allocator, Ui };
from "ui/node" import * as ui;
from "ui/signal" import { signal };
from "web" import { WebHost };

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Ui: host.ui,
    };
    let short = signal(ctx, false);
    let shown = signal(ctx, true);
    let heard = signal(ctx, "");
    ui.mount(
        ctx,
        ui.stack({
            styles: [],
            children: [
                ui.text({ content: .Computed(fn(s) => str.format(s, "heard ${heard.get(s)}")) }),
                ui.button({
                    label: .Const("Shorten"),
                    styles: [],
                    onPress: .Some(fn(c) => short.set(c, true)),
                }),
                ui.button({
                    label: .Const("Remove"),
                    styles: [],
                    onPress: .Some(fn(c) => shown.set(c, false)),
                }),
                ui.stack({
                    styles: [.When(.Cell(short), [.Height(.Px(800))], [.Height(.Px(1000))])],
                    children: [],
                }),
                ui.choose(
                    .Cell(shown),
                    ui.stack({
                        styles: [.Height(.Px(200))],
                        children: [],
                        onVisible: .Some({
                            share: 0.5,
                            run: fn(c, half) => heard.update(c, fn(was) => "${was}${half} "),
                        }),
                    }),
                    ui.empty(),
                ),
                ui.stack({ styles: [.Height(.Px(2000))], children: [] }),
            ],
        }),
        [],
    )
}
"#;

#[test]
fn a_box_hears_whether_half_of_it_shows_as_the_page_scrolls_and_lays_out() {
    let printed = drive(
        "observers-visible",
        VISIBLE_PAGE,
        r#"
const heard = () => body.firstChild.firstChild.textContent;
const top = () => document.querySelectorAll("div")[2].getBoundingClientRect().top + scrollY;
frame();
console.log(heard());
scrollTo(0, top() - innerHeight + 100);
frame();
console.log(heard());
scrollTo(0, top() - innerHeight + 90);
frame();
console.log(heard());
labelled("Shorten").click();
frame();
console.log(heard());
labelled("Remove").click();
scrollTo(0, 0);
frame();
console.log(heard());
"#,
    );
    assert_eq!(
        printed,
        "heard false \n\
         heard false true \n\
         heard false true false \n\
         heard false true false true \n\
         heard false true false true \n"
    );
}

/// A box 100 by 40 pixels below a gap 500 pixels tall, with a `Measure`, and
/// buttons above it that read where it is, take it away and put it back. The
/// line at the top says what the last read answered.
const MEASURE_PAGE: &str = r#"from "core/str" import * as str;
from "platform/effect" import { Allocator, Ui };
from "ui/node" import * as ui;
from "ui/signal" import { signal };
from "web" import { WebHost };

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Ui: host.ui,
    };
    let box = ui.measure(ctx);
    let shown = signal(ctx, true);
    let read = signal(ctx, "nothing read");
    ui.mount(
        ctx,
        ui.stack({
            styles: [],
            children: [
                ui.text({ content: .Cell(read) }),
                ui.button({
                    label: .Const("Where"),
                    styles: [],
                    onPress: .Some(fn(c) => {
                        read.set(
                            c,
                            match (box.bounds(c)) {
                                .Some(at) => str.format(c, "${at.x},${at.y} ${at.width}x${at.height}"),
                                .None => "not mounted",
                            },
                        )
                    }),
                }),
                ui.button({
                    label: .Const("Toggle"),
                    styles: [],
                    onPress: .Some(fn(c) => shown.update(c, fn(was) => !was)),
                }),
                ui.stack({ styles: [.Height(.Px(500))], children: [] }),
                ui.choose(
                    .Cell(shown),
                    ui.stack({
                        styles: [.Width(.Px(100)), .Height(.Px(40))],
                        children: [],
                        measure: .Some(box),
                    }),
                    ui.empty(),
                ),
                ui.stack({ styles: [.Height(.Px(2000))], children: [] }),
            ],
        }),
        [],
    )
}
"#;

#[test]
fn a_measure_reads_where_its_element_is_after_a_scroll_and_nothing_once_it_is_gone() {
    let printed = drive(
        "observers-measure",
        MEASURE_PAGE,
        r#"
const read = () => body.firstChild.firstChild.textContent;
labelled("Where").click();
console.log(read());
scrollTo(0, 120);
labelled("Where").click();
console.log(read());
labelled("Toggle").click();
labelled("Where").click();
console.log(read());
labelled("Toggle").click();
labelled("Where").click();
console.log(read());
"#,
    );
    assert_eq!(
        printed,
        "0.0,500.0 100.0x40.0\n0.0,380.0 100.0x40.0\nnot mounted\n0.0,380.0 100.0x40.0\n"
    );
}
