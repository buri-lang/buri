//! **A page resolves a relative link against the document's base URL
//! (buri-lang/buri#692).**
//!
//! Each test opens [`PAGE`] at `https://example.org:8443/docs/page` in
//! happy-dom, with or without a `<base>`, and reads the link it resolved.

use super::pages::drive_from;

const PAGE: &str = r#"from "core/net/url" import * as url;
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
    let base = url.parse(ctx, web.baseUrl(ctx)).withDefault(url.EMPTY);
    let link = base.resolve(ctx, "./guide?q=1#part").withDefault(url.EMPTY);
    ui.mount(ctx, ui.text({ content: .Const(link.text(ctx)) }), [])
}
"#;

const OPEN: &str = r#"happyDOM.setURL("https://example.org:8443/docs/page");"#;

const READ: &str = "console.log(body.textContent);";

#[test]
fn a_link_resolves_against_the_page_address() {
    let printed = drive_from("base-url-page", PAGE, OPEN, READ);
    assert_eq!(printed, "https://example.org:8443/docs/guide?q=1#part\n");
}

#[test]
fn a_link_resolves_against_the_base_element() {
    let printed = drive_from(
        "base-url-element",
        PAGE,
        &format!(
            "{OPEN}
const base = document.createElement(\"base\");
base.setAttribute(\"href\", \"/v2/\");
document.head.append(base);"
        ),
        READ,
    );
    assert_eq!(printed, "https://example.org:8443/v2/guide?q=1#part\n");
}
