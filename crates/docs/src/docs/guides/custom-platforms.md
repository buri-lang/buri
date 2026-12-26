# Write your own platform

Define custom effects and platforms in your repository to target runtimes Buri does not bundle, such as a Cloudflare Worker with KV storage.

The finished repository lives at `cli/tests/repositories/custom-platforms/cloudflare_kv/repo`:

```text
platform/effect/kv/          the Kv effect, its wrappers, and TestKv
platform/cloudflare_worker/  the platform: CloudflareHost, HostKv, fetch.mjs
lib/sessions/                a library that reads sessions from any Kv
cmd/site/                    the worker
```

## The effect

Place custom effects in packages under `platform/effect/` so multiple platforms can share them.

```buri repo=cli/tests/repositories/custom-platforms/cloudflare_kv/repo package=//platform/effect/kv
export effect Kv {
    fn get(self, namespace: Str, key: Str): Option<Str>;
    fn put(self, namespace: Str, key: Str, value: Str): ();
}

export fn get<C: Kv>(ctx: C, namespace: Str, key: Str): Option<Str> {
    ctx.get(namespace, key)
}

export fn put<C: Kv>(ctx: C, namespace: Str, key: Str, value: Str): () {
    ctx.put(namespace, key, value)
}
```

Ship a test double in the package's `testing` surface, using `core/platforms/testing/state` for mutable state:

```buri repo=cli/tests/repositories/custom-platforms/cloudflare_kv/repo package=//platform/effect/kv role=testing
from "core/map" import * as map;
from "core/map" import { Map };
from "core/platforms/testing/state" import * as state;
from "//platform/effect/kv" import { Kv };

export struct TestKv {
    store: state.State<Map<(Str, Str), Str>>,
}

impl Kv for TestKv {
    fn get(self, namespace: Str, key: Str): Option<Str> {
        state.read(self.store).get((namespace, key))
    }

    fn put(self, namespace: Str, key: Str, value: Str): () {
        state.update(self.store, fn(c, m) => (m.insert(c, (namespace, key), value), ()))
    }
}

export fn kv(): TestKv {
    TestKv { store: state.new(map.empty()) }
}
```

```textproto schema=build
# platform/effect/kv/BUILD.buri
library {
    visibility: ["//visibility:public"]

    testing {}
}
```

## The platform

Declare the platform's entries and backend in `BUILD.buri`:

```textproto schema=build
# platform/cloudflare_worker/BUILD.buri
platform {
    dependencies: ["//platform/effect/kv"]

    entry {
        name: "fetch"
        backend: JS
        js: "fetch.mjs"
    }
}
```

Declare the host struct, entry signature, and bodyless host effect methods in `platform.buri`:

```buri repo=cli/tests/repositories/custom-platforms/cloudflare_kv/repo file=platform/cloudflare_worker/platform.buri
from "platform/effect" import { Request, Response };
from "platform/host" import { HostAllocator, HostClock, HostNetwork, HostStdout };
from "//platform/effect/kv" import { Kv };

export struct CloudflareHost {
    export alloc: HostAllocator,
    export stdout: HostStdout,
    export clock: HostClock,
    export net: HostNetwork,
    export kv: HostKv,
}

export fn fetch(host: CloudflareHost, request: Request): Response;

// fetch.mjs implements both methods.
struct HostKv {}

impl Kv for HostKv {
    fn get(self, namespace: Str, key: Str): Option<Str>;

    fn put(self, namespace: Str, key: Str, value: Str): ();
}
```

Implement the entry adapter and host methods in `fetch.mjs`, importing the compiled entry from `buri:program`:

```js
import { fetch } from "buri:program";
let bindings = {};

export default { fetch(request, env) { bindings = env; return fetch(request); } };
export const HostKv = {
  get: async (self, namespace, key) => (await bindings[namespace].get(key)) ?? undefined,
  put: async (self, namespace, key, value) => bindings[namespace].put(key, value),
};
```

The compiler verifies that `HostKv` exports `get` (3 parameters) and `put` (4 parameters), awaiting `async` methods automatically. `Request` and `Response` map directly to Fetch API types; see [the crossing table](../reference/build/platforms.md#the-crossing-table) for other types.

## The program

Libraries bound `ctx` by `Kv` and compile on any backend:

```buri repo=cli/tests/repositories/custom-platforms/cloudflare_kv/repo package=//lib/sessions
from "core/str" import * as str;
from "platform/effect" import { Allocator };
from "//platform/effect/kv" import * as kv;
from "//platform/effect/kv" import { Kv };

export fn user<C: Allocator + Kv>(ctx: C, token: Str): Option<Str> {
    kv.get(ctx, "SESSIONS", str.format(ctx, "session:${token}"))
}
```

The worker entry binds `host.kv` and delegates to `handle`:

```buri repo=cli/tests/repositories/custom-platforms/cloudflare_kv/repo package=//cmd/site role=entry
from "core/net/http" import * as http;
from "core/str" import * as str;
from "platform/effect" import { Allocator, Request, Response };
from "//lib/sessions" import * as sessions;
from "//platform/cloudflare_worker" import { CloudflareHost };
from "//platform/effect/kv" import { Kv };

export fn fetch(host: CloudflareHost, request: Request): Response {
    handle(
        context {
            Allocator: host.alloc,
            Kv: host.kv,
        },
        request,
    )
}

export fn handle<C: Allocator + Kv>(ctx: C, request: Request): Response {
    match (sessions.user(ctx, request.header("x-session").withDefault(""))) {
        .Some(name) => http.text(ctx, str.format(ctx, "hello ${name}")),
        .None => http.status(401),
    }
}
```

```textproto schema=build
# cmd/site/BUILD.buri
binary {
    dependencies: ["//lib/sessions", "//platform/effect/kv"]
    outputs: [{ platform: "//platform/cloudflare_worker" }]

    test {
        sources: ["test/handle_test.buri"]
        dependencies: ["//platform/effect/kv/testing"]
        backends: [NATIVE, JS]
    }
}
```

Test `handle` on both native and JS backends with `//platform/effect/kv/testing`:

```buri repo=cli/tests/repositories/custom-platforms/cloudflare_kv/repo package=//cmd/site role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Header, Request };
from "platform/effect/testing" import { alloc };
from "//cmd/site/main.buri" import { handle };
from "//platform/effect/kv" import * as store;
from "//platform/effect/kv" import { Kv };
from "//platform/effect/kv/testing" import { kv };

fn request(token: Str): Request {
    Request {
        method: .Get,
        url: "https://site.example/",
        headers: [Header { name: "x-session", value: token }],
        body: [],
        timeoutMillis: 0,
    }
}

test "an unknown token is refused" {
    assert.equal(
        handle(
            context {
                Allocator: alloc(),
                Kv: kv(),
            },
            request("t1"),
        ).status,
        401,
    );
}

test "a known token is greeted" {
    let ctx = context {
        Allocator: alloc(),
        Kv: kv(),
    };
    store.put(ctx, "SESSIONS", "session:t2", "ada");
    assert.equal(handle(ctx, request("t2")).status, 200);
}
```

## Building

```sh
buri test //...
buri build //cmd/site
```

The build writes the worker to `.buri/out/platform/cloudflare_worker/cmd/site/fetch.mjs`. `buri run` rejects worker outputs because the host runtime invokes them.

## Vars and secrets

Expose Cloudflare Worker `env` string bindings through a `Vars` effect that wraps every value in `Secret<Str>`:

```buri repo=cli/tests/repositories/custom-platforms/cloudflare_worker/repo package=//platform/effect/vars
from "core/secret" import * as secret;
from "core/secret" import { Secret };
from "platform/effect" import { Allocator };

/// A worker's vars and secrets: the bindings its runtime hands each request
/// whose value is a string.
export effect Vars {
    fn get(self, name: Str): Option<Str>;
    fn all(self): [(Str, Str)];
}

export fn get<C: Vars>(ctx: C, name: Str): Option<Secret<Str>> {
    ctx.get(name).map(fn(value) => secret.of(value))
}

export fn all<C: Allocator + Vars>(ctx: C): [(Str, Secret<Str>)] {
    ctx.all().map(ctx, fn(pair) => (pair.0, secret.of(pair.1)))
}
```

Reveal non-secret values at the call site with `vars.get(ctx, "GREETING")?.reveal()`. Add `vars: HostVars` to `CloudflareHost` and filter string bindings in `fetch.mjs`:

```js
import { fetch } from "buri:program";
let bindings = {};

export default {
  fetch(request, env) {
    bindings = env ?? {};
    return fetch(request);
  },
};

export const HostVars = {
  get: (self, name) => (typeof bindings[name] === "string" ? bindings[name] : undefined),
  all: (self) => Object.entries(bindings).filter(([, value]) => typeof value === "string"),
};
```

Tests bind `TestVars` from `//platform/effect/vars/testing` (see `cli/tests/repositories/custom-platforms/cloudflare_worker/repo`).

## Limits

- Native platforms offer bundled effects only because bodyless host methods require a `JS` entry file.
- Platforms cannot add backends, linker flags, or native libraries.

See [platforms](../reference/build/platforms.md) for the full specification.
