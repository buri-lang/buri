//! **What a press reaches when an element listens for the pointer.**
//!
//! A browser routes a press's moves, release and click by pointer capture,
//! which happy-dom leaves out, so each test here drives the page with
//! `pointerPress` from `harness::browser`, which routes them as Chromium does.
//! A control inside an element with pointer handlers, or under its own, still
//! gets its click, its caret and its drag selection (#374, #376).

use super::pages::drive;

/// The page `body` is the tree of, above a line showing the signal `said`.
/// `moves` counts the moves a handler hears and `sel` is a field's selection.
fn page(body: &str) -> String {
    format!(
        r#"from "core/str" import * as str;
from "platform/effect" import {{ Allocator, Ui }};
from "ui/node" import * as ui;
from "ui/signal" import {{ signal }};
from "web" import {{ WebHost }};

export fn main(host: WebHost): Result<(), Str> {{
    let ctx = context {{
        Allocator: host.alloc,
        Ui: host.ui,
    }};
    let said = signal(ctx, "nothing");
    let moves = signal(ctx, 0);
    let sel = signal(ctx, (0, 0));
    ui.mount(
        ctx,
        ui.stack({{
            styles: [],
            children: [
                {body},
                ui.text({{
                    content: .Computed(fn(s) => {{
                        let (a, b) = sel.get(s);
                        str.format(s, "said:${{said.get(s)}} moves:${{moves.get(s)}} sel:${{a}},${{b}}")
                    }}),
                }}),
            ],
        }}),
        [],
    )
}}
"#
    )
}

/// Builds the page around `body` and runs `driver` with `said()` defined: the
/// last line of the page.
fn run(name: &str, body: &str, driver: &str) -> String {
    drive(
        name,
        &page(body),
        &format!("const said = () => body.firstChild.lastChild.textContent;\n{driver}"),
    )
}

/// The "Go" button, which says "pressed" when pressed.
const GO: &str = r#"ui.button({ label: .Const("Go"), styles: [], onPress: .Some(fn(c) => said.set(c, "pressed")) })"#;

#[test]
fn a_button_inside_an_element_that_hears_moves_runs_its_press() {
    let body = format!(
        r#"ui.stack({{
                    styles: [],
                    children: [{GO}],
                    onPointerMove: .Some(fn(c, _p) => moves.update(c, fn(n) => n + 1)),
                }})"#
    );
    let printed = run(
        "capture-button-moves",
        &body,
        r#"pointerPress(labelled("Go")); console.log(said());"#,
    );
    assert_eq!(printed, "said:pressed moves:0 sel:0,0\n");
}

#[test]
fn a_button_inside_an_element_that_hears_presses_runs_its_press() {
    let body = format!(
        r#"ui.stack({{
                    styles: [],
                    children: [{GO}],
                    onPointerDown: .Some(fn(c, _p) => moves.update(c, fn(n) => n + 10)),
                    onPointerUp: .Some(fn(c, _p) => moves.update(c, fn(n) => n + 100)),
                }})"#
    );
    let printed = run(
        "capture-button-presses",
        &body,
        r#"pointerPress(labelled("Go")); console.log(said());"#,
    );
    // The element still hears the press and the release over it.
    assert_eq!(printed, "said:pressed moves:110 sel:0,0\n");
}

#[test]
fn a_link_inside_an_element_that_hears_presses_follows() {
    let body = r#"ui.stack({
                    styles: [],
                    children: [
                        ui.link({
                            dest: .Const("/away"),
                            children: [ui.text({ content: .Const("Away") })],
                            styles: [],
                            onFollow: .Some(fn(c, dest) => said.set(c, dest)),
                        }),
                    ],
                    onPointerDown: .Some(fn(_c, _p) => ()),
                })"#;
    let printed = run(
        "capture-link",
        body,
        r#"pointerPress(document.querySelector("a")); console.log(said());"#,
    );
    assert_eq!(printed, "said:/away moves:0 sel:0,0\n");
}

#[test]
fn a_toggle_with_its_own_pointer_handler_flips() {
    let body = r#"ui.toggle({
                    label: .Const("Loud"),
                    kind: .Checkbox,
                    isOn: signal(ctx, false),
                    styles: [],
                    onPointerDown: .Some(fn(c, _p) => said.set(c, "down")),
                })"#;
    let printed = run(
        "capture-toggle",
        body,
        r#"const box = document.querySelector("input[type=checkbox]");
pointerPress(box);
console.log(`${said()} on:${box.checked}`);"#,
    );
    assert_eq!(printed, "said:down moves:0 sel:0,0 on:true\n");
}

#[test]
fn a_picker_with_its_own_pointer_handler_picks_the_option_pressed() {
    let body = r#"ui.picker({
                    label: .Const("Size"),
                    options: [
                        ("s", ui.text({ content: .Const("Small") })),
                        ("m", ui.text({ content: .Const("Medium") })),
                    ],
                    value: signal(ctx, "s"),
                    styles: [],
                    onPointerDown: .Some(fn(c, _p) => said.set(c, "down")),
                })"#;
    let printed = run(
        "capture-picker",
        body,
        r#"const radios = document.querySelectorAll("input[type=radio]");
pointerPress(radios[1]);
console.log(`${said()} picked:${radios[1].checked}`);"#,
    );
    assert_eq!(printed, "said:down moves:0 sel:0,0 picked:true\n");
}

#[test]
fn a_disclosure_with_its_own_pointer_handler_opens_when_its_summary_is_pressed() {
    let body = r#"ui.disclosure({
                    summary: .Const("Details"),
                    isOpen: signal(ctx, false),
                    children: [ui.text({ content: .Const("Body") })],
                    styles: [],
                    onPointerDown: .Some(fn(c, _p) => said.set(c, "down")),
                })"#;
    let printed = run(
        "capture-disclosure",
        body,
        r#"pointerPress(document.querySelector("summary"));
console.log(`${said()} open:${document.querySelector("details").open}`);"#,
    );
    assert_eq!(printed, "said:down moves:0 sel:0,0 open:true\n");
}

/// A multiline field holding "some words to select", keeping its selection in
/// `sel`, with `handlers` after its other properties.
fn field(handlers: &str) -> String {
    format!(
        r#"ui.field({{
                    label: .Const("Text"),
                    kind: .Multiline,
                    value: signal(ctx, "some words to select"),
                    selection: .Some(sel),
                    styles: [],
                    {handlers}
                }})"#
    )
}

#[test]
fn a_field_that_hears_moves_reports_the_caret_a_press_moves() {
    let body = field("onPointerMove: .Some(fn(c, _p) => moves.update(c, fn(n) => n + 1)),");
    let printed = run(
        "capture-field-caret",
        &body,
        r#"const text = document.querySelector("textarea");
pointerPress(text, { at: 4 });
console.log(said());
// A second press in the focused field moves the caret, and only its release
// tells the page.
pointerPress(text, { at: 10 });
console.log(said());"#,
    );
    assert_eq!(
        printed,
        "said:nothing moves:0 sel:4,4\nsaid:nothing moves:0 sel:10,10\n"
    );
}

#[test]
fn a_field_that_hears_moves_selects_what_the_pointer_drags_over() {
    let body = field("onPointerMove: .Some(fn(c, _p) => moves.update(c, fn(n) => n + 1)),");
    let printed = run(
        "capture-field-drag",
        &body,
        r#"const text = document.querySelector("textarea");
pointerPress(text, { at: 5, moves: [[text, 7], [text, 10]] });
console.log(said());"#,
    );
    assert_eq!(printed, "said:nothing moves:2 sel:5,10\n");
}

#[test]
fn a_field_that_hears_presses_reports_the_caret_a_press_moves() {
    let body = field(r#"onPointerDown: .Some(fn(c, _p) => said.set(c, "down")),"#);
    let printed = run(
        "capture-field-press",
        &body,
        r#"const text = document.querySelector("textarea");
pointerPress(text, { at: 4 });
pointerPress(text, { at: 10 });
console.log(said());"#,
    );
    assert_eq!(printed, "said:down moves:0 sel:10,10\n");
}

/// Two boxes side by side: "Pad", with `handlers`, and "Elsewhere".
fn pads(handlers: &str) -> String {
    format!(
        r#"ui.stack({{
                    styles: [],
                    children: [
                        ui.stack({{
                            styles: [],
                            children: [ui.text({{ content: .Const("Pad") }})],
                            {handlers}
                        }}),
                        ui.stack({{ styles: [], children: [ui.text({{ content: .Const("Elsewhere") }})] }}),
                    ],
                }})"#
    )
}

/// Defines `pad` and `elsewhere`, the two boxes `pads` lays out.
const PADS: &str = r#"const [pad, elsewhere] = body.firstChild.firstChild.children;
"#;

#[test]
fn an_element_that_only_hears_moves_does_not_hold_a_press() {
    let body = pads("onPointerMove: .Some(fn(c, _p) => moves.update(c, fn(n) => n + 1)),");
    let printed = run(
        "capture-moves-only",
        &body,
        &format!(
            "{PADS}pointerPress(pad, {{ moves: [[pad], [elsewhere], [elsewhere]] }});\nconsole.log(said());"
        ),
    );
    // Only the move over the pad reaches it.
    assert_eq!(printed, "said:nothing moves:1 sel:0,0\n");
}

#[test]
fn an_element_that_hears_presses_holds_a_press_that_leaves_it() {
    let body = pads(
        r#"onPointerDown: .Some(fn(c, _p) => said.set(c, "down")),
                            onPointerMove: .Some(fn(c, _p) => moves.update(c, fn(n) => n + 1)),"#,
    );
    let printed = run(
        "capture-held",
        &body,
        &format!(
            "{PADS}pointerPress(pad, {{ moves: [[pad], [elsewhere], [elsewhere]] }});\nconsole.log(said());"
        ),
    );
    assert_eq!(printed, "said:down moves:3 sel:0,0\n");
}
