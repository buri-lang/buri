# Build a web server

Build HTTP and WebSocket servers with `core/net/server`, separating inbound `Listen`, `Sockets`, and outbound `Network` capabilities.

## Routes and JSON responses

```textproto schema=build
# cmd/server/BUILD.buri
binary {
    outputs: [{ platform: "native", variant: "macos-arm64" }]
}
```

`native` grants `Listen`. Default `node` outputs grant neither `Listen` nor `Sockets` (see [what refuses to serve](#what-refuses-to-serve)).

```buri
from "core/json" import * as json;
from "core/json" import { Json };
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/str" import * as str;
from "native" import { NativeHost };

// cmd/server/main.buri
from "platform/effect" import { Allocator, Listen, Request, Response, Tasks };

/// One request, answered. An ordinary function over an ordinary context.
export fn route<C: Allocator>(ctx: C, request: Request): Response {
    match (request.path()) {
        "/health" => {
            let body = Json.Object([
                ("status", .Str("ok")),
                ("routes", .Array([.Str("/health"), .Str("/hello")])),
            ]);
            http.json(ctx, json.stringify(ctx, body))
        },
        "/hello" => http.text(ctx, str.format(ctx, "hello, ${request.query()}")),
        _ => http.status(404),
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Listen: host.listen,
        Tasks: host.tasks,
    };
    server
        .serve(ctx, server.Server { port: 3000, onRequest: route })
        .mapErr(server.errorText)
}
```

```text
$ buri build //cmd/server
.buri/out/native/macos-arm64/cmd/server/server (2031008 bytes)
$ buri run //cmd/server &
$ curl -i http://127.0.0.1:3000/health
HTTP/1.1 200 OK
content-type: application/json
content-length: 45
connection: close

{"status":"ok","routes":["/health","/hello"]}
$ curl -s "http://127.0.0.1:3000/hello?name=buri"
hello, name=buri
$ curl -s -o /dev/null -w "%{http_code}" http://127.0.0.1:3000/nope
404
```

`request.path()` returns the path without query or fragment, and `request.query()` returns the text after `?`. `server.serve` requires `Tasks` to run request handlers concurrently.

Optional `Server` fields (host, TLS certificate, timeouts, limits, WebSocket hooks) use runtime defaults when omitted (`buri docs core/net/server`). Use `server.bind` and `server.run` when you need the bound port before serving.

## Shared state with actors

Store state that outlives a request in an actor and capture its `Address` in the handler:

```buri name=counting
# from "core/actor" import * as actor;
# from "core/actor" import { Actor, Address, Stepped };
# from "core/json" import * as json;
# from "core/json" import { Json };
# from "core/net/http" import * as http;
# from "core/net/server" import { Socket };
# from "core/str" import * as str;
# from "platform/effect" import { Allocator, Request, Response, Sockets, Tasks };

/// The counter's protocol: what a handler may send, and what it gets back.
enum Hits {
    Seen,
}

fn hits<C: Allocator + Tasks>(): Actor<C, Int, Hits, Int> {
    Actor {
        state: 0,
        step: fn(c, seen, message) => {
            match (message) {
                .Seen => Stepped { state: seen + 1, answer: seen + 1 },
            }
        },
    }
}

fn route<C: Allocator + Tasks>(
    ctx: C,
    counted: Address<C, Int, Hits, Int>,
    request: Request,
): Response {
    let seen = counted.sendMessage(ctx, .Seen).withDefault(0);
    match (request.path()) {
        "/health" => {
            let body = Json.Object([
                ("status", .Str("ok")),
                ("served", .Num(str.fromInt(ctx, seen))),
            ]);
            http.json(ctx, json.stringify(ctx, body))
        },
        "/hello" => http.text(ctx, str.format(ctx, "hello, ${request.query()}")),
        _ => http.status(404),
    }
}

/// Tells every socket in a room the same thing. `Sockets` and nothing else, so
/// it needs no listener and no port.
fn broadcast<C: Sockets>(ctx: C, room: [Socket], said: Str): () {
    room.foldCtx(ctx, fn(c, _sofar, one) => one.send(c, .Text(said)), ())
}
```

Start the actor in `main` with `let counted = actor.start(ctx, hits());` and set `onRequest: fn(c, request) => route(c, counted, request)` on `Server`:

```text
$ curl -s "http://127.0.0.1:3000/hello?name=buri"
hello, name=buri
$ curl -s http://127.0.0.1:3000/health
{"status":"ok","served":2}
$ curl -s http://127.0.0.1:3000/health
{"status":"ok","served":3}
```

`sendMessage` returns a `Result<T, SendError>` (such as `.Err(.Stopped)`). Handle failures explicitly or drop them with `withDefault` or `ignore` ([`ignored-result`](../reference/lints/ignored-result.md)). See [tasks and actors](./concurrency.md) for the full actor model.

## WebSockets

Add a `websocket` field to `Server` to handle upgrades at an exact path (`WebSocket { path: "/socket", onOpen: …, onMessage: …, onClose: … }`). Paths match verbatim with no query string or trailing-slash normalization, and other paths go to `onRequest`.

`onOpen` returns per-socket state, each hook returns the next state, and `server.run` returns the last closed socket's `onClose` value. A `Socket` handle is inert data you can store in an actor to push messages later (`buri docs core/net/server`).

### Dialing a WebSocket

`core/net/websocket`'s `connect` uses the same three hooks and returns `(CloseReason, State)` on close:

```buri
# from "core/net/server" import { CloseReason };
# from "core/net/websocket" import * as websocket;
# from "core/net/websocket" import { Client };
# from "platform/effect" import { ServeError, Sockets, WebSocketClient };

/// Subscribes once, then counts every frame the server pushes back.
fn following<C: Sockets + WebSocketClient>(
    ctx: C,
): Result<(CloseReason, Int), ServeError> {
    websocket.connect(ctx, Client {
        url: "ws://127.0.0.1:3000/socket",
        onOpen: fn(c, socket, _response) => {
            let _sent = socket.send(c, .Text("subscribe"));
            0
        },
        onMessage: fn(_c, _socket, seen, _message) => seen + 1,
        onClose: fn(_c, _socket, seen, _reason) => seen,
    })
}
```

Every platform grants `WebSocketClient` and `Sockets`. `.Err` means the connection never opened; `.Ok` carries the close reason and final `onClose` state. `onOpen` receives the upgrade `Response`, including any negotiated subprotocol.

### Reconnecting

Call `connect` in a loop to reconnect and carry state from the previous connection:

```buri
# from "core/net/websocket" import * as websocket;
# from "core/net/websocket" import { Client };
# from "core/str" import * as str;
# from "core/time" import * as time;
# from "platform/effect" import { Allocator, Clock, Sockets, WebSocketClient };

fn resuming<C: Allocator + Sockets + WebSocketClient>(token: Str): Client<C, Str> {
    Client {
        url: "ws://127.0.0.1:3000/socket",
        onOpen: fn(c, socket, _response) => {
            let _sent = socket.send(c, .Text(str.format(c, "resume ${token}")));
            token
        },
        onMessage: fn(_c, _socket, sofar, message) => {
            match (message) {
                .Text(text) => text,
                .Binary(_data) => sofar,
            }
        },
        onClose: fn(_c, _socket, sofar, _reason) => sofar,
    }
}

/// Dials again every time the socket ends, waiting longer after each try, and
/// resuming on the token the last one was given.
fn staying<C: Allocator + Clock + Sockets + WebSocketClient>(
    ctx: C,
    token: Str,
    waitMs: Int,
): Str {
    match (websocket.connect(ctx, resuming(token))) {
        .Err(_never) => token,
        .Ok(ended) => {
            let _slept = time.sleep(ctx, time.milliseconds(waitMs));
            staying(ctx, ended.1, waitMs * 2)
        },
    }
}
```

`staying` is a tail call, so repeated reconnects use one stack frame.

In tests, `sockets().dialling([.Text("hi")])` scripts incoming frames and records outgoing frames in `sent()`. In browsers and workers, `connect` suspends without blocking the event loop and delegates the handshake to the host's `WebSocket` implementation.

## Secrets and configuration

`env.get` returns `Secret<Str>`, which formats as `***` in `Show`:

```buri
from "core/env" import * as env;
from "core/secret" import { Secret };
from "platform/effect" import { Environment };

derive Show for Config;
struct Config {
    port: Int,
    apiKey: Secret<Str>,
}

fn load<C: Environment>(ctx: C): Option<Config> {
    let port = env.get(ctx, "PORT")?.reveal().toInt()?;
    .Some(Config { port, apiKey: env.get(ctx, "API_KEY")? })
}
```

Reveal non-secret values like ports when parsing, and reveal secrets only where needed (such as an `Authorization` header). `core/crypto` accepts `Secret` values directly. `Secret` does not implement `Equal`, `ToJson`, or string interpolation. See [secrets](../reference/standard-library.md#secrets) for `crypto.token` and sealing keys.

## Graceful shutdown

```text
$ ./.buri/out/native/macos-arm64/cmd/server/server &
$ curl -s http://127.0.0.1:3000/health
{"status":"ok","served":1}
$ kill -TERM %1
$ wait %1; echo $?
0
```

On `SIGTERM` or `SIGINT`, a listening server stops accepting connections, drains in-flight requests, and returns `.Ok(())` from `serve`. A second signal terminates the process immediately.

Call `listener.close(ctx)` from another task to stop `run` immediately without draining (`buri docs core/net/server`).

## Testing handlers

Call exported handlers directly in tests without binding a port:

```buri role=test use=counting
from "core/testing/assert" import * as assert;
from "platform/effect/testing" import { alloc, sockets, tasks };

test "an unknown path is a 404" {
    let ctx = context {
        Allocator: alloc(),
        Tasks: tasks(),
    };
    let counted = actor.start(ctx, hits());
    let answer = route(ctx, counted, http.request(.Get, "http://localhost/nope"));
    assert.equal(answer.status, 404);
}

test "a broadcast reaches every socket in the room" {
    let pushes = sockets();
    let ctx = context {
        Allocator: alloc(),
        Sockets: pushes,
    };
    let one = pushes.open();
    let two = pushes.open();
    broadcast(ctx, [one, two], "closing time");
    assert.equal(pushes.sent(), [
        (one, .Text("closing time")),
        (two, .Text("closing time")),
    ]);
}
```

Import exported functions from the binary's entry file (`from "//cmd/server/main.buri" import { broadcast, hits, route };`).

```text
$ buri test //cmd/server
3 passed, 0 failed, 0 skipped (0.3s)
```

Use `platform/effect/testing`'s `sockets()` and `tasks()` doubles, and write a custom `impl Listen` struct if you need to fake an acceptor. See [testing your code](./testing.md) and [the runner's context](../reference/build/testing.md#the-runners-context).

## What refuses to serve

Only `native` provides `Listen` and `Tcp`. `Tasks` and `Sockets` are available on every platform.

```text
$ buri build //cmd/server
error: `WebHost` has no field `listen` [unknown-field]
  --> cmd/server/main.buri:57:22
   |
57 |         Listen: host.listen,
   |                      ^^^^^^
   |
   = web does not offer `Listen`; native does
   = fix: build this output for native, or drop `Listen` from the context — a program for two platforms gives each output an entry of its own
```

See [compile to JavaScript](./compile-to-js.md) for multi-platform entries.

## Next

- [Tasks and actors](./concurrency.md) for `parallel`, scopes, and actors.
- [Effects and capabilities](./effects.md) for capability bounds.
- [The standard library](../reference/standard-library.md) for `core/net/server` and `core/net/websocket`.
