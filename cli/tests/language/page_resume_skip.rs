//! **A resumed page drops compile-time-constant static subtrees from `main.mjs`,
//! while keeping reactive branches and CSR (`ui.mount`) intact.**

use super::pages::{drive_from, run_served, served};
use crate::harness::browser::browser;

const SHARED_COMPONENTS: &str = r#"fn header<C>(): Node<C> {
    ui.stack({
        styles: [.Padding(.Px(8))],
        role: .Some(.Banner),
        children: [
            ui.text({ content: .Const("STATIC_HEADER_ONLY_ON_SERVER"), headingLevel: .Some(1) }),
            ui.image({
                source: .Const("<svg viewBox='0 0 24 24'><path d='M12 2L2 22h20z'/></svg>"),
                alt: .Decorative,
                styles: [],
            }),
        ],
    })
}

fn footer<C>(): Node<C> {
    ui.stack({
        styles: [.Padding(.Px(8))],
        role: .Some(.ContentInfo),
        children: [
            ui.text({ content: .Const("STATIC_FOOTER_ONLY_ON_SERVER") }),
            ui.link({
                dest: .Const("https://example.com"),
                styles: [],
                children: [ui.text({ content: .Const("Example") })],
            }),
        ],
    })
}
"#;

const SSR_PAGE: &str = r#"from "core/net/http" import * as http;
from "core/str" import * as str;
from "platform/effect" import { Allocator, Request, Response, Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { signal };
from "ui/web" import * as web;
from "web" import { WebHost };
from "//platform/server" import { ServerHost };

enum Nest {
    Done,
    More(Nest),
}

fn nested<C>(n: Nest): Node<C> {
    match (n) {
        .Done => ui.text({ content: .Const("NESTED_DONE") }),
        .More(inner) => ui.stack({ styles: [], children: [nested(inner)] }),
    }
}

"#;

fn ssr_source() -> String {
    format!(
        r#"{SSR_PAGE}{SHARED_COMPONENTS}
fn page<C: Ui>(ctx: C): Node<C> {{
    let _ = {{}};
    let count = signal(ctx, 0);
    let shown = signal(ctx, false);
    let choose_branch = ui.text({{ content: .Const("CHOOSE_STATIC_BRANCH") }});
    ui.stack({{
        styles: [],
        role: .Some(.Main),
        children: [
            header(),
            ui.text({{ content: .Const("STATIC_SUBTITLE_ONLY_ON_SERVER") }}),
            nested(.More(.Done)),
            ui.button({{
                label: .Computed(fn(s) => str.format(s, "count ${{count.get(s)}}")),
                styles: [],
                onPress: .Some(fn(c) => count.update(c, fn(n) => n + 1)),
            }}),
            ui.button({{
                label: .Const("toggle"),
                styles: [],
                onPress: .Some(fn(c) => shown.update(c, fn(b) => !b)),
            }}),
            ui.choose(
                .Cell(shown),
                choose_branch,
                ui.empty(),
            ),
            ui.computed(fn(s) => {{
                if (shown.get(s)) {{
                    ui.text({{ content: .Const("COMPUTED_STATIC_BRANCH") }})
                }} else {{
                    ui.empty()
                }}
            }}),
            footer(),
        ],
    }})
}}

export fn main(host: WebHost): Result<(), Str> {{
    let ctx = context {{
        Allocator: host.alloc,
        Ui: host.ui,
    }};
    web.resume(ctx, page(ctx))
}}

export fn fetch(host: ServerHost, request: Request): Response {{
    let ctx = context {{
        Allocator: host.alloc,
        Ui: host.ui,
    }};
    http.html(
        ctx,
        web.shell(
            ctx,
            request.path(),
            web.defaultDocument(),
            web.render(ctx, page(ctx)),
            .Null,
        ),
    )
}}
"#
    )
}

#[test]
fn resumed_page_drops_static_subtrees_and_keeps_dynamic_branches() {
    let scratch = served("resume-static-skip", &ssr_source());
    let client_js = std::fs::read_to_string(scratch.root.join(".buri/out/web/cmd/page/main.mjs"))
        .expect("client main.mjs");
    let server_js = std::fs::read_to_string(
        scratch
            .root
            .join(".buri/out/platform/server/cmd/page/fetch.mjs"),
    )
    .expect("server fetch.mjs");

    // Static subtrees outside reactive boundaries stay on the server and are
    // absent from the resumed client bundle.
    for static_text in [
        "STATIC_HEADER_ONLY_ON_SERVER",
        "STATIC_SUBTITLE_ONLY_ON_SERVER",
        "STATIC_FOOTER_ONLY_ON_SERVER",
        "M12 2L2 22h20z",
    ] {
        assert!(
            server_js.contains(static_text),
            "server bundle must keep static text {static_text}"
        );
        assert!(
            !client_js.contains(static_text),
            "resumed client bundle must drop static text {static_text}"
        );
    }

    // Static text inside `ui.choose` and `ui.computed` must remain on the
    // client because toggling the signal builds those nodes fresh.
    for dynamic_text in ["CHOOSE_STATIC_BRANCH", "COMPUTED_STATIC_BRANCH"] {
        assert!(
            client_js.contains(dynamic_text),
            "resumed client bundle must keep reactive branch text {dynamic_text}"
        );
    }

    let driver = format!(
        r##"{}
const tick = () => new Promise((done) => setTimeout(done, 0));
const {{ default: server }} = await import("./.buri/out/platform/server/cmd/page/fetch.mjs");
parse(await (await server.fetch(new Request("http://localhost/"))).text());
const header = document.querySelector("header");
const footer = document.querySelector("footer");
const counter = [...document.querySelectorAll("button")].find((b) => b.textContent.startsWith("count"));
await import("./.buri/out/web/cmd/page/main.mjs");
await tick();
console.log(document.querySelector("header") === header ? "same header" : "new header");
console.log(document.querySelector("footer") === footer ? "same footer" : "new footer");
console.log(document.querySelector("header h1").textContent);
console.log(document.querySelector("footer a").textContent);
counter.click();
await tick();
console.log(counter.textContent);
const toggle = [...document.querySelectorAll("button")].find((b) => b.textContent === "toggle");
toggle.click();
await tick();
console.log(document.querySelector("main").textContent.includes("CHOOSE_STATIC_BRANCH") ? "choose ok" : "choose missing");
console.log(document.querySelector("main").textContent.includes("COMPUTED_STATIC_BRANCH") ? "computed ok" : "computed missing");
"##,
        browser()
    );
    let path = scratch.write("drive.mjs", &driver);
    assert_eq!(
        run_served(&path, "resume-static-skip"),
        "same header\n\
         same footer\n\
         STATIC_HEADER_ONLY_ON_SERVER\n\
         Example\n\
         count 1\n\
         choose ok\n\
         computed ok\n"
    );
}

#[test]
fn csr_page_mounts_static_subtrees_intact() {
    let source = format!(
        r#"from "core/str" import * as str;
from "platform/effect" import {{ Allocator, Ui }};
from "ui/node" import * as ui;
from "ui/node" import {{ Node }};
from "ui/signal" import {{ signal }};
from "web" import {{ WebHost }};

{SHARED_COMPONENTS}
fn csr_page<C: Ui>(ctx: C): Node<C> {{
    let count = signal(ctx, 0);
    ui.stack({{
        styles: [],
        role: .Some(.Main),
        children: [
            header(),
            ui.button({{
                label: .Computed(fn(s) => str.format(s, "count ${{count.get(s)}}")),
                styles: [],
                onPress: .Some(fn(c) => count.update(c, fn(n) => n + 1)),
            }}),
            footer(),
        ],
    }})
}}

export fn main(host: WebHost): Result<(), Str> {{
    let ctx = context {{
        Allocator: host.alloc,
        Ui: host.ui,
    }};
    ui.mount(ctx, csr_page(ctx), [])
}}
"#
    );
    let out = drive_from(
        "csr-static-intact",
        &source,
        "",
        r##"
const tick = () => new Promise((done) => setTimeout(done, 0));
await tick();
console.log(document.querySelector("header h1").textContent);
console.log(document.querySelector("footer a").textContent);
const btn = document.querySelector("button");
btn.click();
await tick();
console.log(btn.textContent);
"##,
    );
    assert_eq!(
        out,
        "STATIC_HEADER_ONLY_ON_SERVER\n\
         Example\n\
         count 1\n"
    );
}

#[test]
fn resumed_page_reports_missing_skipped_element() {
    let scratch = served("resume-skip-mismatch", &ssr_source());
    let driver = format!(
        r##"{}
const tick = () => new Promise((done) => setTimeout(done, 0));
const {{ default: server }} = await import("./.buri/out/platform/server/cmd/page/fetch.mjs");
const html = await (await server.fetch(new Request("http://localhost/"))).text();
// Remove the skipped `<header>` before resuming.
parse(html.replace(/<header[^>]*>.*?<\/header>/s, ""));
const errors = [];
console.error = (...args) => errors.push(args.join(" "));
await import("./.buri/out/web/cmd/page/main.mjs");
await tick();
process.exitCode = 0;
console.log(errors.some((e) => e.includes("this page is not the markup the server sent")) ? "mismatch reported" : errors.join(" | "));
"##,
        browser()
    );
    let path = scratch.write("drive.mjs", &driver);
    assert_eq!(
        run_served(&path, "resume-skip-mismatch"),
        "mismatch reported\n"
    );
}
