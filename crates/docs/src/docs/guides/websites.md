# Build a website

A website is one binary with two entries. A worker answers the request: it
builds the tree, renders it to HTML, and sends a document with the state it
rendered from embedded in it. A page picks that document up: it reads the state
back out, builds the same tree from it, and resumes on the markup that arrived —
nothing is rendered again, and the buttons work.

Both halves are the same `ui/node` tree and the same `main.buri`.
[User interfaces](./user-interfaces.md) is the tree; this page is what a server
does with one.

## Two outputs, two entries

```textproto schema=build
# cmd/site/BUILD.buri
binary {
    outputs: [{ platform: "web" }, { platform: "//platform/cloudflare_worker" }]
}
```

The worker is a platform the repository writes, `//platform/cloudflare_worker`,
a smaller version of the one [Write your own platform](./custom-platforms.md)
builds. Its host holds an allocator and standard output:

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

That is two artifacts out of one build: `.buri/out/web/cmd/site/main.mjs` and
`.buri/out/platform/cloudflare_worker/cmd/site/fetch.mjs`. Each entry is its
own dead-code root, so the page never carries the renderer the worker uses and
the worker never carries the page's half. `main` takes `WebHost` and binds
`Ui: host.ui`; `fetch` takes `CloudflareHost` and binds `host.alloc`.
[Build files](../reference/build/build-files.md) has the rules.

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

## What the worker sends

`GET /` answers `200 text/html; charset=utf-8`:

```html
<!doctype html>
<html lang="en">
<head><meta charset="utf-8" /><meta name="viewport" content="width=device-width, initial-scale=1" /><title>Buri</title></head>
<body><main><h1>Buri</h1><span>visitors: 3</span><button type="button" aria-label="say thanks">say thanks</button><button type="button" aria-label="about">about</button><article><span>home</span></article></main><script id="buri-state" type="application/json" data-path="/">{"title":"Buri","visitors":3}</script></body>
</html>
```

`render` is the renderer `mount` uses, pointed at a document the runtime
supplies rather than at a browser's. There is no second renderer, so what the
worker writes is what the page would have built. It takes the context the
tree's rows are built with, so a row that makes a signal makes it here too. A
handler is never called: what comes back is text.

`shell` writes the document around it. The state goes in a
`<script id="buri-state">`, which a browser neither runs nor renders, and every
`<` in it is escaped, so a string holding `</script>` closes nothing. The path it
was rendered for rides on the same script as `data-path`, and the stylesheet the
compiler extracted goes in the head, so the page the reader sees first is already
styled.

Markup can write a `dialog` open but not modal, so a body holding one also gets
a one-line inline script that calls `showModal` on each open dialog as the
browser parses the page. The reader gets a real modal before the page's script
arrives: the page behind it is inert, and Escape shuts it. `resume` keeps it
as it is, and a dialog the reader already shut stays shut, its `isOpen` written
`false`. A dialog inside a shut dialog or a shut `disclosure` is written shut,
so the script leaves it alone. One inside a stack `Removed` takes out at the
reader's width stays shut until `resume` decides.

A Content-Security-Policy that refuses inline scripts leaves the dialog open
but not modal until `resume` runs. HTML has no markup for a modal dialog, so
nothing but a script fixes that. The script is the same on every page, so a
policy can allow just it with a `'sha256-…'` source of its text.

## The head is a value

`web.Document` is what the head says: `title` names the tab and `lang` names the
language. Build one from `defaultDocument` and write the fields this page
differs in. Routing is a match, so a page's title is a match too:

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

Hand that to `shell` beside the tree the same match built, and each route names
its own tab.

The page's half is `web.title`, because the `index.html` a `web` output ships
knows nothing about the route:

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

The title is a `Prop<Str>`, so it follows the route the way the tree does: a
computation over `route` is rewritten on every navigation, and a `.Const` names
the tab once.

## Routing is a match

There is no route table. `page` takes the path as a `Prop<Str>` and matches on
it, and the two callers differ in one argument:

- the worker passes `.Const(request.path())`, which reads once and registers
  nothing;
- the page passes `web.route(ctx)`, which is the address bar as a signal.

`ui.computed` is what makes the difference matter. It re-runs when something it
read has changed, so navigating re-renders the subtree that read the path and
nothing else. That is `Watch`: the closure gets a `Scope`, which reads the graph
and can do nothing else, which is what makes it safe to re-run whenever the
runtime likes.

Put it around as little as it can go around. Above the `computed` in `page` sit
the heading, the visitor count and the two buttons, and none of them reads the
path — so a navigation leaves those nodes exactly where they are, listeners and
all.

Text is rendered outside the closure, in `main` and in `fetch`, because a
`Scope` cannot allocate: a closure may not capture a capability, so turning an
interpolation into a `Str` has to happen where there is a context. Prepare what
varies there and capture it. `state.toJson(ctx)` names a context for the same
reason — rendering JSON allocates.

The label and the handlers are parameters of `page` for a different reason: they
are the halves only a page has. A handler writes a signal, which needs `Ui`, and
a worker's context grants none — so the worker passes a constant and handlers
that do nothing, and the page passes a signal, one handler that writes it and
one that navigates. The markup is the same either way, which is what a resume
needs.

## The page navigates itself

`web.navigate(ctx, path)` goes somewhere without loading a document, as the
"about" button above does. It pushes a history entry, then writes the signal
`route` wraps, so only the subtree that read the path re-renders. Every other
signal keeps its value, which a `ui.link` can't manage: a link loads a new
document and builds the app again from nothing.

`web.replace(ctx, path)` does the same in place of the current history entry.
That's what a redirect wants, as in `main` above: Back onto `/index.html` would
only send the reader forward again.

Both need `Location` **and** `Ui`: one to move the address bar, one to write the
signal. Reach another site with a `ui.link`, so the reader sees where it goes.

`navigate` opens the new page at its top, as a document load does. Back and
Forward return to where the reader had scrolled. To scroll anywhere else, call
`web.scrollTo(ctx, x, y)` with CSS pixels from the page's top left corner:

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

It scrolls the window at once rather than smoothly.

`web.scrollOffset(ctx)` reads how far the window is scrolled, as a
`Prop<ScrollOffset>`. The document does the scrolling, so there's no nested
scroll container to hang an `onScroll` on:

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

It starts where the window is, including a position the browser restored, and
changes on every scroll. In a test, `address` has no window: its offset starts
at the top and `scrollTo` moves it.

`web.back(ctx)` is the reader's Back button, pressed by the page:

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

It adds no entry, so the browser's Forward still returns to the page the reader
left. Navigating to the previous path instead would push it again, and the
browser's Back would then go forward. The signal `route` wraps is written once
the browser gets there.

In a test, `platform/effect/testing`'s `address(ctx, "/")` keeps a history the
same way, so a test presses Back and checks where it landed:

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

## A link that navigates

A `ui.button` calling `navigate` navigates, but it is not a link: no `href`, so
no middle-click, no ⌘-click, no "open in new tab", no status-bar preview, and a
screen reader announces an action rather than a link. `web.routeLink` is that
navigation *as* a link:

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

It takes `ui.link`'s config and renders a real `<a href="/about">`, so the
reader gets everything an anchor is, and `isCurrent` marks the page they're on
with `aria-current`. A plain left-click does what `navigate` does, so the
signals survive. A middle-click, or ⌘/Ctrl/Shift/Alt with the left button,
falls through to the browser, which opens the tab or the window the reader
asked for. An `onFollow` of your own replaces `navigate`. It needs `Location`
and `Ui`, the same as `navigate`.

Reach for `web.routeLink` for in-app navigation and `ui.link` for another site.

## What the page does

`web.state(ctx)` answers the JSON text `shell` was given. Read it back with
`json.parse` and `json.decode` — the pair the worker encoded it with — and build
the tree out of what comes back. That tree is what the page hands `resume`.

`web.resume(ctx, tree)` takes the document over. It creates no element and no
run of text: the renderer walks the tree against the markup that arrived, takes
the node already sitting where each one belongs, and adds what markup cannot
carry — the listeners, and the computations that re-run when a signal changes.
So the button the *server* wrote works on the first press, and the reader never
sees the page rebuilt.

It is the one renderer doing this, not a second one that reads markup, which is
why what a resume expects is exactly what a mount would have built.

`web.path(ctx)` reads the signal `route` wraps once, for a page that only wants
to know where it is.

## The address is checked first

`shell` writes the path it rendered for beside the state, and `resume` compares
it against the address bar before it walks a single node:

```text
this page is not the page the server sent: it was rendered at / and the address is /about
```

Without that, two routes that render the same *shape* resume into each other and
nothing notices — a `/` and an `/about` that are both a heading and a paragraph
adopt each other's markup happily, and the reader ends up looking at one page
with the other page's handlers on it.

A query string and a fragment are not part of a path and are not compared.
`Request.path` leaves both out and so does the address bar, so `/notes?page=2`
and `/notes#top` are the same page as `/notes`.

Markup no `shell` wrote carries no path, and then only the shape below is
checked.

## A tree the markup does not match

A resume also fails where the tree and the document disagree — a page built from
a state the server did not send:

```text
this page is not the markup the server sent: wanted <button>, found nothing left
this page is not the markup the server sent: <main> holds more than the tree does
```

Both are the `.Err` from `resume`, and the page above turns it into `main`'s.
The first is a node the tree wanted and the markup does not have; the second is
the same disagreement from the other end, a node the markup has and the tree
never accounted for. A resume that guessed would leave the reader looking at
both answers, so it stops and names what it found.

Text and attributes are the exception: a run of text or an attribute that
differs is written rather than refused, because the numbers a page renders come
from a state that is allowed to have moved on. What is refused is the *shape* —
an element that is not there, one that is not the same element, or one the tree
never accounted for.

Resume once. A second `resume` on the same document walks markup the first one
has already taken over, so it answers the same `.Err`.

A worker's tree holds no `field` and no `toggle`. Both bind to a `Signal`, and
only `Ui` makes one — which a worker does not have. Render the shell of a form
on the server and build the fields on the page, or make the whole form a page
that mounts rather than resumes.

## Resume one part of a page

A page your server builds some other way can still hold a Buri tree. Render the
tree into an element of the page, then hand `resumeIn` that element's `id`:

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

`resumeIn` checks what the target holds the way `resume` checks a body, and
touches nothing around it. Its default styles reach only inside the target, so
the article keeps its layout. A page with no element of that `id` gets an
`.Err`, and nothing on it changes.

## Location is the page's alone

A worker has no address bar. It's handed a request and reads the path off
that, `Request.path`. `web` implements `HostLocation` itself, in its
`main.mjs`, and `CloudflareHost` has no `location`, so a `fetch` that asks
for one is refused on the line that asked:

```text
$ buri build //cmd/site
error: `CloudflareHost` has no field `location` [unknown-field]
   --> cmd/site/main.buri:160:24
    |
160 |         Location: host.location,
    |                        ^^^^^^^^
```

## Keep data across a reload

A page forgets its signals when the reader reloads. `Storage` keeps bytes under
string keys that outlive the page, in the browser's IndexedDB:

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

`storage.get`, `set`, `delete` and `keys(ctx, prefix)` each wait on the
browser without blocking the page. A full quota is `.QuotaExceeded`, and a
private window, blocked site data or a browser with no IndexedDB is `.Refused`
with the browser's reason. Neither stops the program.

A test binds `web/storage/testing`'s in-memory store. `reload()` opens the same
store again, the way a reloaded page does:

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

`testing.refused(why)` is a store that answers every call with `.Refused(why)`.

Only `web` offers `Storage`. A native or `node` entry that binds `host.storage`
is refused, as a worker asking for `location` is above.

## Copy to the clipboard

`clipboard.writeText` puts plain text on the reader's clipboard and says
whether it worked:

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

A browser allows the write only during the reader's press, so call it from a
press handler before anything the handler waits on. `.Denied` means the browser
refused, and `.Unsupported` means it has no clipboard, as on a page served over
plain HTTP. Bind `host.clipboard` in `main`; only `web` offers `Clipboard`.

In a test, `web/clipboard/testing`'s `clipboard()` holds what was written, and
`refusing(.Denied)` refuses every write:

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

`web.baseUrl(ctx)` is the absolute URL the page's relative links resolve
against. Hand it to `Url.resolve`, and the same binary links right at any
origin and port:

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

At `https://example.org:8443/docs/page`, `absolute(ctx, "./guide?q=1#part")` is
`https://example.org:8443/docs/guide?q=1#part`. Under `<base href="/v2/">` it's
`https://example.org:8443/v2/guide?q=1#part`, because the base is the
document's `baseURI`. In a test, `address(ctx, "/docs/page")` answers
`http://localhost/docs/page`.

## Show the reader's local time

`timezone.local(ctx, at)` reads an instant in the reader's own time zone, by
the browser's rules:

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

In New York, 2026-01-15T12:00Z is `2026-01-15T07:00:00.000-05:00` and
2026-07-15T12:00Z is `2026-07-15T08:00:00.000-04:00`. A fixed offset gets one
of the two wrong. `timezone.offsetAt(ctx, at)` is the offset alone, in minutes.
Bind `host.timeZone` in `main`; only `web` offers `TimeZone`.

In a test, `web/timezone/testing`'s `fixed(-300)` is one offset all year, and
`zone` takes a rule:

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

## Look at it locally

`buri run` builds the page and serves it, so there is nothing to write and
nothing to install:

```text
$ buri run //cmd/site
serving //cmd/site on http://127.0.0.1:4000/
```

A path naming a file gets that file, and any other path without an extension
gets `index.html`, so `/about` arrives with `/about` in the address bar and the
match above sees it. `--watch` rebuilds on a save, and every response is
`Cache-Control: no-store`, so a reload shows the new build.
[`buri run`](../reference/cli/run.md) has the port, the flags and the rest.

It serves `web`'s own `index.html`, not the document `fetch` renders, so a
resuming `main` reports markup no `shell` wrote. To see the resumed page, run
the worker with its host's own local tooling.

## Next

- [User interfaces](./user-interfaces.md) — the tree, signals, styles and
  themes.
- [Build a web server](./web-server.md) — the other way to answer a request,
  with a port of your own.
- [The standard library](../reference/standard-library.md) — every function
  `ui/web` exports, and everything under them.
