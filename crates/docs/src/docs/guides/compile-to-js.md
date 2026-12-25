# Compile to JavaScript

Configure a binary's `outputs` field to compile Buri programs to JavaScript for Node, Bun, or the browser.

## Building for Node or Bun

```textproto schema=build
# cmd/web/BUILD.buri
binary {
    dependencies: ["//lib/ledger", "//lib/money"]
    tags: ["client"]

    outputs: [{ platform: "node" }]
}
```

```text
$ buri build //cmd/web
.buri/out/node/cmd/web/web.mjs (3543 bytes)
```

```text
$ node .buri/out/node/cmd/web/web.mjs
basket total: $36.50
```

`platform: "node"` emits one self-contained ES module with no `package.json`, bundler, or runtime dependencies. Binaries with no `outputs` field default to `node`.

Run it with `buri run //cmd/web` (using `bun` or the runtime in `BURI_JS`), or pass the `.mjs` file directly to `node` or `bun`.

Under `buri run` and `buri test`, child processes inherit ignored signals like `SIGHUP`, and the JS engine gets a 64 MiB stack (17 MiB on macOS under `bun`). Direct `node` or `bun` invocations use the engine's ~1 MiB default stack.

## Building alongside a native binary

List multiple entries in `outputs` to build native and JavaScript artifacts from one package. Give each output its own entry function to accept its platform host, then delegate to a shared function over `ctx`.

```textproto schema=build file=cmd/app/BUILD.buri
binary {
    outputs: [
        { platform: "native", variant: "linux-x86_64" },
        {
            platform: "node"
            entries: [{ name: "main", function: "mainForNode" }]
        },
    ]
}
```

```buri file=cmd/app/main.buri
# from "core/io" import * as io;
from "native" import { NativeHost };
from "node" import { NodeHost };
# from "platform/effect" import { Allocator, Stdout };

export fn main(host: NativeHost): Result<(), Str> {
    run(context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    })
}

export fn mainForNode(host: NodeHost): Result<(), Str> {
    run(context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    })
}

fn run<C: Allocator + Stdout>(ctx: C): Result<(), Str> {
    io.println(ctx, "hello").mapErr(fn(_e) => "could not write")
}
```

`buri build` builds every output. Pass `--output=node` to `buri build` or `buri run` to target one. `NodeHost` omits `listen` and `tcp`.

## Building for the browser

`platform: "web"` takes no `variant`.

```textproto schema=build
# cmd/basket/BUILD.buri
binary {
    sources: ["model.buri", "state.buri", "theme.buri", "view.buri"]
    dependencies: ["//lib/kit", "//lib/ledger", "//lib/money"]
    tags: ["client"]

    outputs: [{ platform: "web" }]
}
```

```text
$ buri build //cmd/basket
.buri/out/web/cmd/basket/main.mjs (59889 bytes)
$ ls .buri/out/web/cmd/basket/
index.html  main.css  main.mjs
```

The build emits `main.mjs`, extracted `main.css`, and an `index.html` that loads both. Serve the output directory. See [user interfaces](./user-interfaces.md) for writing browser UIs, and [write your own platform](./custom-platforms.md) for custom JavaScript hosts like Cloudflare Workers.

## Lazy loading

`lazy.load` splits a function and its exclusive dependencies into a sibling chunk.

```buri
from "core/io" import * as io;
from "core/lazy" import * as lazy;
from "platform/effect" import { Stdout };

fn editor<C: Stdout>(ctx: C): () {
    io.println(ctx, "editing").ignore()
}

fn open<C: Stdout>(ctx: C, wanted: Bool): () {
    if (wanted) {
        let page = lazy.load(editor);
        page(ctx)
    } else {
        io.println(ctx, "reading").ignore()
    }
}
```

```text
$ ls .buri/out/web/cmd/basket/
index.html  main.0.mjs  main.css  main.mjs
```

The browser fetches `main.0.mjs` on demand relative to the module's URL with no extra configuration. Native builds ignore `lazy.load` and return the function directly.

## Platform differences

Only the host's effects change across platforms. `WebHost` offers `ui`, `watch`, and `location`, and omits `fs`, `stdin`, `env`, and `proc`. Accessing an unsupported host field triggers `unknown-field` with a note listing supporting platforms.

Language semantics stay identical because Buri has no conditional compilation. `Int` (`I64`) compiles to `BigInt`, preserving full 64-bit precision past `2^53`.

Use tags to keep server-only libraries out of JavaScript outputs ([enforce policy with tags](./tags-policy.md)). See [`build-files.md`](../reference/build/build-files.md) and [`tags.md`](../reference/build/tags.md) for schema details.
