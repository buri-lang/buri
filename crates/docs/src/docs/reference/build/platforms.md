# Platforms

Every binary output targets either a built-in platform (`native`, `node`, `web`) or a repository `platform` rule declared under `platform/`.

```textproto schema=build
binary {
    outputs: [{ platform: "//platform/cloudflare_worker" }]
}
```

## The platform rule

```textproto schema=build
platform {
    dependencies: ["//platform/effect/kv"]

    entry {
        name: "fetch"
        backend: JS
        js: "fetch.mjs"
    }
    assets: ["wrangler.toml"]
}
```

- Place `platform` rules under `platform/`, outside `platform/effect/` (`misplaced-rule`).
- Declare at least one `entry` (`platform-missing-entry`) with unique `name` (`duplicate-platform-entry`) and `backend` (`NATIVE` or `JS`, `platform-entry-missing-field`). Each entry compiles to a file named after it (`fetch.mjs` or native `bootstrap`). Setting `js` on a `NATIVE` entry fails with `js-outside-js-entry`.
- `variants` lists valid `variant` names for outputs; `variant_required: true` requires every output to pick one. Every entry must declare the chosen variant. `NATIVE` entries parse variants as `<os>-<arch>` (such as `linux-arm64`, else `invalid-platform-variant`) and default to the host target.
- `assets` copies files beside every output. Including `index.html` lets `buri run` serve the built page. Outputs of platforms with assets cannot set `artifact_name` (`misplaced-artifact-name`).
- `sources` and `dependencies` supply the rule's other `.buri` files and libraries imported by `platform.buri`. An output's platform is an implicit dependency of its binary and obeys visibility, tags, and `platforms` rules.

## `platform.buri`

`platform.buri` declares the host struct, bodiless entry signatures, and custom production structs ([full walkthrough](../../guides/custom-platforms.md#the-platform)):

```text
export struct CloudflareHost { export alloc: HostAllocator, export kv: HostKv }
export fn fetch(host: CloudflareHost, request: Request): Response;

struct HostKv {}
impl Kv for HostKv { fn get(self, namespace: Str, key: Str): Option<Str>; ... }
```

- Every field on the host struct must be a fieldless production struct from `platform/host` or the platform itself (`host-field-not-production`). The CLI constructs the host and passes it to the entry.
- The binary function implementing an entry must match its signature and host type (`entry-host-mismatch`, `entry-missing-host`). It defaults to the entry's name unless overridden in `entries`.
- Backend-unsupported host fields fail with `effect-not-on-backend`: `JS` lacks `Listen` and `Tcp`, and `NATIVE` lacks `Ui` and `Watch`. Any `JS` platform may include `HostUi` and `HostWatch`.
- Bodiless methods on custom production structs are implemented by the entry's `js` file for every struct reachable from that entry's host. Custom structs require a `JS` entry (`custom-effect-outside-js`) with a `js` file (`missing-host-file`).
- Only `platform.buri` may import `platform/host` or declare bodiless functions.

## The `js` file

The CLI bundles each entry's `js` file with the compiled program, importing the entry from `buri:program`:

```js
import { fetch } from "buri:program";
let bindings = {};

export default { fetch(request, env) { bindings = env; return fetch(request); } };
export const HostKv = {
  get: async (self, namespace, key) => (await bindings[namespace].get(key)) ?? undefined,
  put: async (self, namespace, key, value) => bindings[namespace].put(key, value),
};
```

- Export an object named after each custom production struct with one function per method (`self` included). Missing methods or parameter-count mismatches fail with `host-file-missing-method`.
- Other exports (such as `default`), re-exports, and top-level `await` work normally.
- `buri:program` exports only the entry by name (`unknown-export`).
- Mark Promise-returning methods `async`. The compiler awaits `async` methods and methods returning `Request` or `Response`; a non-`async` method returning a Promise throws at runtime.
- Import `signal(value)` and `write(id, value)` from `buri:ui` to drive reactive signals from JS.
- Entries without a `js` file must use `fn(host: H): Result<(), Str>` and run directly under `buri run`. Entries with a `js` file fail with `entry-not-runnable` unless the platform ships `index.html`.

## `web`

The built-in `web` platform follows the same model. Its `main.mjs` starts `main` and implements `HostLocation` over `location`, `history`, and `popstate`:

```js
import { main } from "buri:program";
import { signal, write } from "buri:ui";

let address;
export const HostLocation = {
  path: (self) => (address ??= signal(location.pathname)),
  push: (self, path) => {
    history.pushState({}, "", path);
    scrollTo({ left: 0, top: 0, behavior: "instant" });
  },
  replace: (self, path) => history.replaceState({}, "", path),
  back: (self) => history.back(),
  scrollTo: (self, x, y) => scrollTo({ left: x, top: y, behavior: "instant" }),
};
await main();
```

`WebHost` combines backend `ui` and `watch` with browser effects implemented in `main.mjs`:

- `location` (`Location`) over browser history
- `storage` (`Storage` from `web/storage`) over IndexedDB ([example](../../guides/websites.md#keep-data-across-a-reload))
- `clipboard` (`Clipboard` from `web/clipboard`) over the system clipboard
- `timeZone` (`TimeZone` from `web/timezone`) over `Date` timezone offsets

Its `index.html` asset loads `/main.mjs` and `/main.css`.

## The crossing table

Values cross between Buri and a platform's `js` file as follows:

| Buri                    | JavaScript                     |
|---|---|
| `Str`, `Bool`, `F64`    | `string`, `boolean`, `number`  |
| `Int`, other integers   | `bigint`                       |
| `[U8]`                  | `Uint8Array`                   |
| `[T]`, a tuple          | `Array`                        |
| `Option<T>`, `()`       | the value, or `undefined`      |
| `Result<T, Str>`        | the value, or a thrown `Error` |
| a struct                | a plain object of its fields   |
| `Request`, `Response`   | the Fetch standard's           |

- `Result` crosses only as a return value, and JS `null` arrives as `None`.
- `Option<Option<T>>`, `Option<()>`, and other unsupported types fail with `type-not-crossable`.
- A production struct's `self` arrives as `{}`.

## Effect packages

Define custom effects in libraries under `platform/effect/` so every platform can share them:

```text
platform/effect/kv/lib.buri           effect Kv, and the functions get and put
platform/effect/kv/testing/lib.buri   TestKv, the test implementation
```

- Declaring an effect outside `platform/effect/` fails with `effect-outside-effect-directory`.
- Every effect requires a test implementation in its `testing` surface (`effect-missing-test-implementation`), storing mutable state in `core/platforms/testing/state`.
- Callers use the package's wrapper functions (`kv.get(ctx, ...)`) rather than calling effect methods directly.

## Libraries and tags

Target a repository platform by label in `library.platforms` or in tag `requires`/`forbids`:

```textproto schema=build
library {
    platforms: ["//platform/cloudflare_worker"]
}
```

`backends: [JS]` admits all `JS` platforms, including repository platforms. Unknown platform labels fail with `unknown-platform`.

## Caching and layout

An output's key hashes its platform's `BUILD.buri`, `platform.buri`, `sources`, `js` files, `assets`, and `dependencies`; `--watch` monitors the same files. Repository platform outputs write to `.buri/out/platform/<name>/<package>/` (with `<variant>/` after `<name>` when set). Built-in platforms write to `.buri/out/<platform>/<package>/`.
