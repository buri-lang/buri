//! **A tree mounts or resumes inside one element of a page it doesn't own
//! (buri-lang/buri#693).**
//!
//! `ui.mountIn` and `web.resumeIn` put a tree inside the element with a given
//! `id`, and leave everything around it as it was: the markup, and the layout,
//! because the default styles a tree brings reach only inside its targets. Two
//! targets update on their own, and a target that isn't on the page is an
//! error that changes nothing.
//!
//! Each test builds a page for `web`, imports it into happy-dom's document and
//! prints what a reader sees: the article around the targets, the `display` a
//! browser gives its elements, any style rule that reaches past the targets,
//! and the counters after presses.

use super::pages::{drive_from, run_served, served};
use crate::harness::browser::browser;

/// A counter: a button labelled `name` and its count, held in a signal the
/// counter makes from its context.
const COUNTER: &str = r#"fn counter<C: Ui>(ctx: C, name: Str): Node<C> {
    let count = signal(ctx, 0);
    ui.button({
        label: .Computed(fn(s) => str.format(s, "${name} ${count.get(s)}")),
        styles: [.Padding(.Px(4))],
        onPress: .Some(fn(c) => count.update(c, fn(n) => n + 1)),
    })
}
"#;

const IMPORTS: &str = r#"from "core/str" import * as str;
from "platform/effect" import { Allocator, Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { signal };
from "web" import { WebHost };
"#;

/// An article with two empty targets, `a` and `b`, between its paragraphs.
const ARTICLE: &str = r#"<article><p>First paragraph</p><div id="a"></div><p>Middle paragraph</p><div id="b"></div><p>Last paragraph</p></article>"#;

/// What a reader sees, for the drivers below.
///
///  * `article()`: each child of the article, with its `id` and its text.
///  * `layout()`: the `display` of the article, its paragraphs, and the
///    counter in `a`.
///  * `reaching()`: every selector in the page's sheets that matches an
///    element outside the targets, or `nothing outside`.
///  * `pressOn(name)`: clicks the button whose label starts with `name`.
const SEE: &str = r##"
const tick = () => new Promise((done) => setTimeout(done, 0));
const article = () =>
  [...document.querySelector("article").children]
    .map((e) => `${e.localName}${e.id ? "#" + e.id : ""} "${e.textContent}"`)
    .join(", ");
const layout = () => {
  const counter = document.querySelector("#a button");
  const p = document.querySelector("article > p");
  return `article ${display(document.querySelector("article"))}, p ${display(p)}, counter ${counter === null ? "missing" : display(counter)}`;
};
// The selectors of each rule in `text`, inside `@media` too.
const selectors = (text, out) => {
  let at = 0;
  while (true) {
    const open = text.indexOf("{", at);
    if (open < 0) return out;
    let end = open + 1;
    for (let depth = 1; depth > 0 && end < text.length; end++) {
      if (text[end] === "{") depth++;
      else if (text[end] === "}") depth--;
    }
    const head = text.slice(at, open).trim();
    if (head.startsWith("@media")) selectors(text.slice(open + 1, end - 1), out);
    else if (!head.startsWith("@")) {
      let depth = 0;
      let from = 0;
      for (let i = 0; i <= head.length; i++) {
        const c = head[i];
        if (c === "(") depth++;
        else if (c === ")") depth--;
        else if (i === head.length || (c === "," && depth === 0)) {
          out.push(head.slice(from, i).trim());
          from = i + 1;
        }
      }
    }
    at = end;
  }
};
const outside = () =>
  [document.documentElement, document.head, body, ...body.querySelectorAll("*")].filter(
    (e) => e.closest("#a, #b") === null,
  );
const reaching = () => {
  const found = new Set();
  for (const style of document.querySelectorAll("style")) {
    for (const selector of selectors(style.textContent, [])) {
      const on = selector.split("::")[0] || "*";
      if (outside().some((e) => e.matches(on))) found.add(selector);
    }
  }
  return found.size === 0 ? "nothing outside" : [...found].join(" ; ");
};
const pressOn = async (name) => {
  [...body.querySelectorAll("button")].find((b) => b.getAttribute("aria-label").startsWith(name)).click();
  await tick();
};
"##;

/// Two counters mounted in `a` and `b` of an article the page already holds:
/// they land inside their targets with the paragraphs around them as they
/// were, the article keeps its layout while the counter gets the tree's, no
/// style reaches past the targets, the first counter's page theme included,
/// and each counter counts its own presses.
#[test]
fn two_trees_mount_inside_named_elements_and_leave_the_page_around_them() {
    let source = format!(
        r#"{IMPORTS}from "ui/theme" import * as theme;

{COUNTER}
export fn main(host: WebHost): Result<(), Str> {{
    let ctx = context {{
        Allocator: host.alloc,
        Ui: host.ui,
    }};
    let () = ui.mountIn(ctx, "a", counter(ctx, "First"), [theme.page(.Rgb(0, 0, 128), .Rgb(255, 255, 0))])?;
    ui.mountIn(ctx, "b", counter(ctx, "Second"), [])
}}
"#
    );
    let before = format!("body.innerHTML = {ARTICLE:?};");
    let driver = format!(
        "{SEE}\nawait tick();\nconsole.log(article());\nconsole.log(layout());\nconsole.log(reaching());\n\
         await pressOn(\"First\");\nawait pressOn(\"First\");\nawait pressOn(\"Second\");\nconsole.log(article());\n"
    );
    let out = drive_from("page-mount-in", &source, &before, &driver);
    assert_eq!(
        out,
        "p \"First paragraph\", div#a \"First 0\", p \"Middle paragraph\", div#b \"Second 0\", p \"Last paragraph\"\n\
         article block, p block, counter flex\n\
         nothing outside\n\
         p \"First paragraph\", div#a \"First 2\", p \"Middle paragraph\", div#b \"Second 1\", p \"Last paragraph\"\n"
    );
}

/// A mount and a resume into elements the page doesn't have each answer an
/// error naming the `id`, and the document is left exactly as it was: no
/// stylesheet, no theme and no markup.
#[test]
fn a_target_the_page_does_not_have_is_an_error_and_changes_nothing() {
    let source = format!(
        r#"{IMPORTS}from "ui/theme" import * as theme;
from "ui/web" import * as web;

{COUNTER}
export fn main(host: WebHost): Result<(), Str> {{
    let ctx = context {{
        Allocator: host.alloc,
        Ui: host.ui,
    }};
    let resumed = web.resumeIn(ctx, "nowhere", counter(ctx, "Lost"));
    let mounted = ui.mountIn(
        ctx,
        "elsewhere",
        counter(ctx, "Lost"),
        [theme.page(.Rgb(0, 0, 128), .Rgb(255, 255, 0))],
    );
    match (resumed) {{
        .Err(first) => match (mounted) {{
            .Err(second) => .Err([first, second].join(ctx, " / ")),
            .Ok(_done) => .Ok(()),
        }},
        .Ok(_done) => .Ok(()),
    }}
}}
"#
    );
    let before = format!(
        "body.innerHTML = {ARTICLE:?};\nconst untouched = document.documentElement.outerHTML;\n\
         const errors = [];\nconsole.error = (message) => errors.push(String(message));"
    );
    let driver = "await new Promise((done) => setTimeout(done, 0));\nprocess.exitCode = 0;\n\
         console.log(errors.join(\"\\n\"));\n\
         console.log(document.documentElement.outerHTML === untouched ? \"unchanged\" : document.documentElement.outerHTML);\n";
    let out = drive_from("page-target-missing", &source, &before, driver);
    assert_eq!(
        out,
        "nothing on this page has the id \"nowhere\" to resume in / \
         nothing on this page has the id \"elsewhere\" to mount in\n\
         unchanged\n"
    );
}

/// A server sends an article with a counter rendered into each of `a` and
/// `b`, and the page resumes each in its own target: the buttons are the ones
/// the server wrote, the article's markup is what arrived, the default styles
/// reach only inside the targets, and each counter counts its own presses.
#[test]
fn two_trees_resume_inside_named_elements_and_leave_the_page_around_them() {
    let page = format!(
        r#"from "core/net/http" import * as http;
from "core/str" import * as str;
from "platform/effect" import {{ Allocator, Request, Response, Ui }};
from "ui/node" import * as ui;
from "ui/node" import {{ Node }};
from "ui/signal" import {{ signal }};
from "ui/web" import * as web;
from "web" import {{ WebHost }};
from "//platform/server" import {{ ServerHost }};

{COUNTER}
export fn main(host: WebHost): Result<(), Str> {{
    let ctx = context {{
        Allocator: host.alloc,
        Ui: host.ui,
    }};
    let () = web.resumeIn(ctx, "a", counter(ctx, "First"))?;
    web.resumeIn(ctx, "b", counter(ctx, "Second"))
}}

export fn fetch(host: ServerHost, request: Request): Response {{
    let ctx = context {{
        Allocator: host.alloc,
        Ui: host.ui,
    }};
    http.html(
        ctx,
        [
            "<!doctype html><html><head><title>Post</title></head><body><article><p>First paragraph</p><div id=\"a\">",
            web.render(ctx, counter(ctx, "First")),
            "</div><p>Middle paragraph</p><div id=\"b\">",
            web.render(ctx, counter(ctx, "Second")),
            "</div><p>Last paragraph</p></article></body></html>",
        ].join(ctx, ""),
    )
}}
"#
    );
    let scratch = served("page-resume-in", &page);
    let driver = format!(
        r##"{}
{SEE}
const {{ default: server }} = await import("./.buri/out/platform/server/cmd/page/fetch.mjs");
parse(await (await server.fetch(new Request("http://localhost/"))).text());
const sent = document.querySelector("article").outerHTML;
const button = document.querySelector("#a button");
await import("./.buri/out/web/cmd/page/main.mjs");
await tick();
const now = () => document.querySelector("article").outerHTML.replace(/<!--.*?-->/gs, "");
console.log(now() === sent ? "the markup the server sent" : now());
console.log(document.querySelector("#a button") === button ? "the button the server sent" : "a new button");
console.log(layout());
console.log(reaching());
await pressOn("First");
await pressOn("First");
await pressOn("Second");
console.log(article());
"##,
        browser()
    );
    let path = scratch.write("drive.mjs", &driver);
    assert_eq!(
        run_served(&path, "served"),
        "the markup the server sent\n\
         the button the server sent\n\
         article block, p block, counter flex\n\
         nothing outside\n\
         p \"First paragraph\", div#a \"First 2\", p \"Middle paragraph\", div#b \"Second 1\", p \"Last paragraph\"\n"
    );
}
