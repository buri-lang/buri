# Build a website

Build a server-rendered website as one binary with a worker entry that renders HTML and a web entry that resumes interactivity on the same `ui/node` tree.

## Two outputs, two entries

```textproto schema=build
# cmd/site/BUILD.buri
binary {
    outputs: [{ platform: "web" }, { platform: "//platform/cloudflare_worker" }]
}
```

The worker platform declares a host with allocator and stdout effects:

```text
// platform/cloudflare_worker/platform.buri
from "platform/effect" import { Request, Response };
from "platform/host" import { HostAllocator, HostStdout };

export struct CloudflareHost {
    export alloc: HostAllocator,
    export stdout: HostStdout,
}

export fn fetch(host: CloudflareHost, request: Request): Response;
```

One build emits `.buri/out/web/cmd/site/main.mjs` and `.buri/out/platform/cloudflare_worker/cmd/site/fetch.mjs`. Each entry is its own dead-code root, so the browser bundle excludes the server renderer and the worker excludes client code. See [write your own platform](./custom-platforms.md) and [build files](../reference/build/build-files.md).

## The whole program

```buri repo=cli/tests/repositories/concurrency/website/repo package=//cmd/site role=entry
// A website: one binary, two entries, one tree.

from "core/io" import * as io;
from "core/json" import * as json;
from "core/json" import { FromJson, ToJson };
from "core/net/http" import * as http;
from "core/str" import * as str;
from "platform/effect" import {
    Allocator, Location, Request, Response, Stdout, Ui, Watch,
};
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/prop" import { Prop };
from "ui/signal" import { signal };
from "ui/web" import * as web;
from "web" import { WebHost };
from "//platform/cloudflare_worker" import { CloudflareHost };

derive FromJson, ToJson for Site;
/// What the page is rendered from. The worker sends it with the document, and
/// the page reads it back out.
struct Site {
    title: Str,
    visitors: Int,
}

fn site(): Site {
    Site { title: "Buri", visitors: 3 }
}

/// The whole site, as one function of the path.
///
/// The label and the two handlers are parameters because they are the halves
/// only a page has: the worker passes a constant and handlers that do nothing,
/// and the page passes a signal, one handler that writes it and one that
/// navigates. Everything else is the same tree on both sides, which is what
/// makes the markup match.
///
/// Only the last child reads the path, so only the last child is rebuilt when
/// the reader navigates. The button above it keeps the signal it is bound to.
fn page<C>(
    path: Prop<Str>,
    title: Str,
    visitors: Str,
    label: Prop<Str>,
    onPress: fn(C) => (),
    onGo: fn(C) => (),
): Node<C> {
    ui.stack({
        styles: [],
        children: [
            ui.text({ content: .Const(title), headingLevel: .Some(1) }),
            ui.text({ content: .Const(visitors) }),
            ui.button({ label: label, styles: [], onPress: .Some(onPress) }),
            ui.button({ label: .Const("about"), styles: [], onPress: .Some(onGo) }),
            ui.computed(fn(scope) => at(path.read(scope))),
        ],
        role: .Some(.Main),
    })
}

/// Routing: an ordinary match on the path.
fn at<C>(path: Str): Node<C> {
    match (path) {
        "/" => {
            ui.stack({
                styles: [],
                children: [ui.text({ content: .Const("home") })],
                role: .Some(.Article),
            })
        },
        "/about" => {
            ui.stack({
                styles: [],
                children: [
                    ui.text({ content: .Const("About"), headingLevel: .Some(2) }),
                ],
                role: .Some(.Article),
            })
        },
        _other => {
            ui.stack({
                styles: [],
                children: [ui.text({ content: .Const("no page here") })],
                role: .Some(.Article),
            })
        },
    }
}

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        Ui: host.ui,
        Watch: host.watch,
        Location: host.location,
    };
    // The state the worker sent, read back before anything is built: the tree
    // the page resumes with is the tree the worker rendered, and this is what
    // it was rendered from.
    let sent = web.state(ctx).withDefault("null");
    let state = json
        .decode(ctx, json.parse(ctx, sent).withDefault(.Null))
        .withDefault(Site { title: "no state", visitors: 0 });
    let thanks = signal(ctx, "say thanks");
    let tree = page(
        web.route(ctx),
        state.title,
        str.format(ctx, "visitors: ${state.visitors}"),
        .Cell(thanks),
        fn(c) => thanks.set(c, "thanks"),
        fn(c) => web.navigate(c, "/about"),
    );
    match (web.resume(ctx, tree)) {
        .Err(why) => .Err(why),
        .Ok(_) => {
            // A redirect. `/index.html` is not a page here, so the entry is
            // replaced rather than pushed: Back would otherwise take the reader
            // to the address they were just sent away from.
            let _ = if (web.path(ctx) == "/index.html") {
                web.replace(ctx, "/")
            } else {
                ()
            };
            match (io.println(ctx, "resumed ${web.path(ctx)} ${sent}")) {
                .Ok(_written) => .Ok(()),
                .Err(_e) => .Err("the page has nowhere to print"),
            }
        },
    }
}

export fn fetch(host: CloudflareHost, request: Request): Response {
    let ctx = context {
        Allocator: host.alloc,
    };
    let state = site();
    http.html(
        ctx,
        web.shell(
            ctx,
            request.path(),
            web.Document { ..web.defaultDocument(), title: state.title },
            web.render(
                ctx,
                page(
                    .Const(request.path()),
                    state.title,
                    str.format(ctx, "visitors: ${state.visitors}"),
                    .Const("say thanks"),
                    fn(_ctx) => (),
                    fn(_ctx) => (),
                ),
            ),
            state.toJson(ctx),
        ),
    )
}
```

## Server rendering

`GET /` returns `200 text/html; charset=utf-8`:

```html
<!doctype html>
<html lang="en">
<head><meta charset="utf-8" /><meta name="viewport" content="width=device-width, initial-scale=1" /><title>Buri</title></head>
<body><main><h1>Buri</h1><span>visitors: 3</span><button type="button" aria-label="say thanks">say thanks</button><button type="button" aria-label="about">about</button><article><span>home</span></article></main><script id="buri-state" type="application/json" data-path="/">{"title":"Buri","visitors":3}</script></body>
</html>
```

`web.render` runs the same renderer as `ui.mount` against an in-memory document, ignoring event handlers. `web.shell` wraps the markup in an HTML document, includes the extracted stylesheet, and embeds the state JSON in `<script id="buri-state" data-path="...">` with `<` escaped.

For open `dialog` elements, `shell` emits a fixed inline script calling `showModal()` so dialogs are modal before JS loads. Under a strict Content-Security-Policy, allow that script by its `'sha256-...'` hash.

## Document head and title

Build a `web.Document` from `web.defaultDocument()` to set the document `title` and `lang` for `web.shell`:

```buri
# from "ui/web" import * as web;

fn document(path: Str): web.Document {
    let title = match (path) {
        "/about" => "About — Buri",
        _other => "Buri",
    };
    web.Document { ..web.defaultDocument(), title }
}
```

On the client, update the tab title reactively with `web.title`:

```buri
# from "platform/effect" import { Location, Ui };
# from "ui/web" import * as web;

fn name<C: Location + Ui>(ctx: C): () {
    let path = web.route(ctx);
    web.title(
        ctx,
        .Computed(fn(scope) => {
            match (path.read(scope)) {
                "/about" => "About — Buri",
                _other => "Buri",
            }
        }),
    )
}
```

## Routing

Pass the path as a `Prop<Str>`: the worker passes `.Const(request.path())`, and the page passes `web.route(ctx)`.

Wrap only the route-dependent subtree in `ui.computed` so navigation leaves surrounding nodes and signals intact. Format strings and encode JSON where `ctx` is available, because `ui.computed`'s `Scope` cannot allocate. Pass page-only signals and handlers as parameters so the worker can supply constants and no-op handlers while rendering identical markup.

## The page navigates itself

`web.navigate(ctx, path)` pushes a history entry and updates `web.route(ctx)` without reloading the page, preserving other signals. `web.replace(ctx, path)` replaces the current entry for redirects. Both require `Location` and `Ui`.

`navigate` scrolls to the top; Back and Forward restore prior scroll positions. Call `web.scrollTo(ctx, x, y)` to jump to a position immediately:

```buri
# from "platform/effect" import { Location, Ui };
# from "ui/node" import * as ui;
# from "ui/node" import { Node };
# from "ui/web" import * as web;

fn toTop<C: Location + Ui>(): Node<C> {
    ui.button({
        label: .Const("Back to top"),
        styles: [],
        onPress: .Some(fn(c) => web.scrollTo(c, 0.0, 0.0)),
    })
}
```

Read the window's scroll position reactively with `web.scrollOffset(ctx)`:

```buri
# from "platform/effect" import { Location, Ui };
# from "ui/node" import * as ui;
# from "ui/node" import { Node };
# from "ui/web" import * as web;

fn toTopOnceScrolled<C: Location + Ui>(ctx: C): Node<C> {
    let offset = web.scrollOffset(ctx);
    ui.choose(
        .Computed(fn(scope) => offset.read(scope).y > 400.0),
        ui.button({
            label: .Const("Back to top"),
            styles: [],
            onPress: .Some(fn(c) => web.scrollTo(c, 0.0, 0.0)),
        }),
        ui.empty(),
    )
}
```

Trigger browser Back navigation with `web.back(ctx)`:

```buri
# from "platform/effect" import { Location, Ui };
# from "ui/node" import * as ui;
# from "ui/node" import { Node };
# from "ui/web" import * as web;

fn backButton<C: Location + Ui>(): Node<C> {
    ui.button({
        label: .Const("Back"),
        styles: [],
        onPress: .Some(fn(c) => web.back(c)),
    })
}
```

Test navigation and history with `platform/effect/testing`'s `address`:

```buri role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Location, Ui, Watch };
from "platform/effect/testing" import { address, headless, observer };
from "ui/web" import * as web;

test "back returns to the page the reader came from" {
    let ctx = context {
        Ui: headless(),
        Watch: observer(),
        Location: address(headless(), "/"),
    };
    web.navigate(ctx, "/reports");
    web.navigate(ctx, "/reports/2026");
    web.back(ctx);
    assert.equal(web.path(ctx), "/reports");
}
```

## Route links

Use `web.routeLink` for in-app navigation so the browser renders a real `<a href>` with modifier-click support and `aria-current`:

```buri
# from "platform/effect" import { Location, Ui };
# from "ui/node" import * as ui;
# from "ui/node" import { Node };
# from "ui/web" import * as web;

/// A menu row that navigates without loading a document, and says so while
/// the reader is on the page it goes to.
fn about<C: Location + Ui>(ctx: C): Node<C> {
    let route = web.route(ctx);
    web.routeLink({
        dest: .Const("/about"),
        styles: [],
        children: [ui.text({ content: .Const("about") })],
        isCurrent: .Some(.Computed(fn(s) => route.read(s) == "/about")),
    })
}
```

Plain left-clicks call `web.navigate` (or your `onFollow` handler); middle and modifier clicks fall through to the browser. Use `ui.link` for external URLs.

## Resuming markup

Read the embedded JSON with `web.state(ctx)`, decode it, build the same tree, and call `web.resume(ctx, tree)` to attach listeners and reactive computations to the existing DOM without recreating elements. Use `web.path(ctx)` for a one-time path read.

`resume` compares `data-path` against the address bar first, ignoring query strings and fragments:

```text
this page is not the page the server sent: it was rendered at / and the address is /about
```

`resume` also returns `.Err` if the DOM shape disagrees with the tree or if called twice on the same document:

```text
this page is not the markup the server sent: wanted <button>, found nothing left
this page is not the markup the server sent: <main> holds more than the tree does
```

Text and attribute differences are updated in place. Because workers lack `Ui` and cannot create signals, build signal-backed form controls (`field`, `toggle`) on the client.

## Resuming part of a page

Embed a Buri subtree inside externally rendered HTML with `web.resumeIn(ctx, id, tree)`:

```buri
# from "core/net/http" import * as http;
# from "core/net/http" import { Response };
# from "platform/effect" import { Allocator, Ui };
# from "ui/node" import * as ui;
# from "ui/node" import { Node };
# from "ui/web" import * as web;
#
fn counter<C>(): Node<C> {
    ui.text({ content: .Const("0") })
}

// The worker.
fn post<C: Allocator>(ctx: C): Response {
    let tree = web.render(ctx, counter());
    let page = ["<article><p>First</p><div id=\"counter\">", tree, "</div></article>"];
    http.html(ctx, page.join(ctx, ""))
}

// The page.
fn takeOver<C: Ui>(ctx: C): Result<(), Str> {
    web.resumeIn(ctx, "counter", counter())
}
```

`resumeIn` scopes default styles to the target element and returns `.Err` if the `id` is missing.

## Host capability checks

Workers have no address bar and read paths from `Request.path`. Binding `host.location` on `CloudflareHost` fails at compile time:

```text
$ buri build //cmd/site
error: `CloudflareHost` has no field `location` [unknown-field]
   --> cmd/site/main.buri:160:24
    |
160 |         Location: host.location,
    |                        ^^^^^^^^
```

## Keep data across a reload

`web/storage` persists bytes under string keys in IndexedDB (available on `web` only):

```buri platform=web
from "core/bytes" import * as bytes;
from "platform/effect" import { Allocator };
from "web" import { WebHost };
from "web/storage" import * as storage;
from "web/storage" import { Storage, StorageError };

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Storage: host.storage,
    };
    match (keepDraft(ctx, "hello")) {
        .Ok(()) => .Ok(()),
        .Err(.QuotaExceeded) => .Err("storage is full"),
        .Err(.Refused(why)) => .Err(why),
    }
}

fn keepDraft<C: Allocator + Storage>(ctx: C, text: Str): Result<(), StorageError> {
    storage.set(ctx, "draft", bytes.toUtf8(ctx, text))
}
```

`storage.get`, `set`, `delete`, and `keys(ctx, prefix)` run asynchronously without blocking the page, returning `.QuotaExceeded` or `.Refused(why)` on failure.

Test persistence and quota errors with `web/storage/testing` (`storage()`, `reload()`, `withQuota(n)`, `refused(why)`):

```buri role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
from "web/storage" import * as storage;
from "web/storage" import { Storage };
from "web/storage/testing" import * as testing;

test "a draft survives a reload" {
    let page = testing.storage();
    let ctx = context {
        Allocator: alloc(),
        Storage: page,
    };
    assert.equal(storage.set(ctx, "draft", [104, 105]), .Ok(()));
    let reloaded = context {
        Allocator: alloc(),
        Storage: page.reload(),
    };
    assert.equal(storage.get(reloaded, "draft"), .Ok(.Some([104, 105])));
}

test "a full store refuses the write" {
    let ctx = context {
        Allocator: alloc(),
        Storage: testing.storage().withQuota(1),
    };
    assert.equal(storage.set(ctx, "draft", [104, 105]), .Err(.QuotaExceeded));
}
```

## Copy to the clipboard

`web/clipboard` writes plain text to the browser clipboard (`web` only):

```buri
# from "platform/effect" import { Ui };
# from "ui/node" import * as ui;
# from "ui/node" import { Node };
# from "ui/signal" import { Signal };
from "web/clipboard" import * as clipboard;
from "web/clipboard" import { Clipboard };

fn copyButton<C: Clipboard + Ui>(said: Signal<Str>): Node<C> {
    ui.button({
        label: .Const("Copy"),
        styles: [],
        onPress: .Some(fn(c) => {
            let outcome = match (clipboard.writeText(c, "hello")) {
                .Ok(()) => "Copied",
                .Err(_why) => "Select the text and copy it",
            };
            said.set(c, outcome)
        }),
    })
}
```

Call `clipboard.writeText` directly inside a press handler before any async work. Errors return `.Denied` or `.Unsupported` (for example, over plain HTTP).

Test clipboard writes with `web/clipboard/testing` (`clipboard()`, `refusing(.Denied)`):

```buri role=test
from "core/testing/assert" import * as assert;
from "web/clipboard" import * as clipboard;
from "web/clipboard" import { Clipboard };
from "web/clipboard/testing" import * as testing;

test "copying puts the text on the clipboard" {
    let board = testing.clipboard();
    let ctx = context {
        Clipboard: board,
    };
    assert.equal(clipboard.writeText(ctx, "hello"), .Ok(()));
    assert.equal(board.text(), .Some("hello"));
}
```

## Resolve a relative link

Pass `web.baseUrl(ctx)` (the document's `baseURI`) to `Url.resolve` to build absolute URLs at any origin or `<base>` path:

```buri
# from "core/net/url" import * as url;
# from "platform/effect" import { Allocator, Location };
# from "ui/web" import * as web;

fn absolute<C: Allocator + Location>(ctx: C, link: Str): Str {
    let base = url.parse(ctx, web.baseUrl(ctx)).withDefault(url.EMPTY);
    match (base.resolve(ctx, link)) {
        .Ok(to) => to.text(ctx),
        .Err(_) => link,
    }
}
```

In tests, `address(ctx, "/docs/page")` reports `http://localhost/docs/page`.

## Show the reader's local time

`web/timezone` converts an `Instant` using the browser's time zone rules (`web` only):

```buri
from "core/date" import * as date;
from "core/time" import { Instant };
from "platform/effect" import { Allocator };
from "web/timezone" import * as timezone;
from "web/timezone" import { TimeZone };

fn stamp<C: Allocator + TimeZone>(ctx: C, at: Instant): Str {
    date.formatZoned(ctx, timezone.local(ctx, at))
}
```

Use `timezone.offsetAt(ctx, at)` for the offset in minutes. Test with `web/timezone/testing`'s `fixed(minutes)` or `zone(fn)`:

```buri role=test
from "core/testing/assert" import * as assert;
from "core/time" import { Instant };
from "web/timezone" import * as timezone;
from "web/timezone" import { TimeZone };
from "web/timezone/testing" import * as testing;

test "New York moves its clocks on 2026-03-08" {
    let ctx = context {
        TimeZone: testing.zone(fn(at) => {
            if (at < Instant(1_772_953_200_000)) { -300 } else { -240 }
        }),
    };
    assert.equal(timezone.offsetAt(ctx, Instant(1_768_478_400_000)), -300);
    assert.equal(timezone.offsetAt(ctx, Instant(1_784_116_800_000)), -240);
}
```

## Local development

Run `buri run //cmd/site` to build and serve the `web` output locally:

```text
$ buri run //cmd/site
serving //cmd/site on http://127.0.0.1:4000/
```

Missing paths without file extensions fall back to `index.html`, `--watch` rebuilds on save, and responses send `Cache-Control: no-store` ([`buri run`](../reference/cli/run.md)).

`buri run` serves `web`'s `index.html` without worker SSR; use your worker host's local runner to test `web.resume`.

## Next

- [User interfaces](./user-interfaces.md) for trees, signals, styles, and themes.
- [Build a web server](./web-server.md) for standalone native HTTP servers.
- [The standard library](../reference/standard-library.md) for `ui/web`, `web/storage`, `web/clipboard`, and `web/timezone`.
