# Platforms

Every output targets one platform. `native`, `node` and `web` come with the
toolchain. A repository writes its own as a `platform` rule under `platform/`,
and an output names it by label:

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

- **Location.** Under `platform/`, outside `platform/effect/`. Anywhere else is
  `misplaced-rule`.
- **`entry`** names one way in, its `backend` (`NATIVE` or `JS`), and on `JS` an
  optional `js` file. An output builds every entry, each to a file named after
  it: `fetch.mjs`, or a native `bootstrap`. A rule has at least one entry
  (`platform-missing-entry`), each with a `name` and a `backend`
  (`platform-entry-missing-field`), and no two with one name
  (`duplicate-platform-entry`). `js` on a `NATIVE` entry is
  `js-outside-js-entry`.
- **An entry's `variants`** are names an output picks between with `variant`,
  and `variant_required: true` makes every output pick one. An output's
  variant is one every entry declares. A `NATIVE` entry reads its target from
  the variant, `<os>-<arch>` as in `linux-arm64` (anything else is
  `invalid-platform-variant`), and builds the host's without one.
- **`assets`** are files copied beside every output. An `index.html` among
  them makes every output a page, which `buri run` serves after building every
  entry. The assets load each entry by its file's name, so an output of a
  platform with assets takes no `artifact_name` (`misplaced-artifact-name`).
- **`sources`** and **`dependencies`** are the rule's other `.buri` files and
  the libraries `platform.buri` imports. An output's platform is a dependency of
  its binary without being listed, and its dependencies are held to visibility,
  tags and `platforms` like the binary's own.

## `platform.buri`

The platform's surface: its host type, its entries without bodies, and its own
production structs.

```text
export struct CloudflareHost { export alloc: HostAllocator, export kv: HostKv }
export fn fetch(host: CloudflareHost, request: Request): Response;

struct HostKv {}
impl Kv for HostKv { fn get(self, namespace: Str, key: Str): Option<Str>; ... }
```

The whole file is in [the guide](../../guides/custom-platforms.md#the-platform).

- **The host type** lists what the platform offers, one production struct per
  field: a struct with no fields, from `platform/host` or the platform's own.
  Anything else is `host-field-not-production`. The CLI builds the value and
  hands it to the entry.
- **The function filling an entry** has the declaration's signature. It's the
  function of the same name unless the output's `entries` names another.
  Another host is `entry-host-mismatch`, and no host is `entry-missing-host`.
- **A field the backend lacks** is `effect-not-on-backend`: `JS` has no `Listen`
  or `Tcp`, and `NATIVE` no `Ui` or `Watch`. Any `JS` platform may offer
  `HostUi` and `HostWatch`.
- **The platform's own structs** have bodiless methods, which the entry's `js`
  file implements for each struct its host reaches: a field's struct, and any
  struct that one's fields or methods use. A struct only another entry's host
  reaches isn't this file's. Only `JS` entries have one, so on `NATIVE` such a field is
  `custom-effect-outside-js`, and on a `JS` entry without one it's
  `missing-host-file`.
- Only `platform.buri` may import `platform/host` or declare a function without
  a body.

## The `js` file

The CLI bundles each entry's `js` file with the compiled program into one
module, written at the entry's name. The file imports the entry from
`buri:program`:

```js
import { fetch } from "buri:program";
let bindings = {};

export default { fetch(request, env) { bindings = env; return fetch(request); } };
export const HostKv = {
  get: async (self, namespace, key) => (await bindings[namespace].get(key)) ?? undefined,
  put: async (self, namespace, key, value) => bindings[namespace].put(key, value),
};
```

- **An export named after a production struct implements it**, as an object
  with one function per method: `export const HostKv = { get: (self, ...) => ... }`.
  The build checks every method is there with the same parameter count, `self`
  included. A gap is `host-file-missing-method`.
- **Every other export is the module's own**, such as `default` here. The file
  may re-export from other modules, and may `await` at its top level.
- **`buri:program` exports the artifact's entry**, by the entry's name, and
  nothing else. Importing another name, a default included, is
  `unknown-export`.
- **An `async` method is awaited, and any other answers at once.** Write a
  method that returns a promise `async`, and leave `async` off one that
  doesn't: a caller of an `async` method waits too, and a `ui.each` row can't.
  A method without `async` that returns a promise throws at the call, naming
  itself. One whose answer holds a `Request` or a `Response` is awaited either
  way, since reading one waits.
- **`buri:ui` hands the file the reactive graph**, for a method that answers a
  signal: `signal(value)` makes one and answers its id, and `write(id, value)`
  replaces its value. A `Str` is a string.
- An entry without a `js` file starts itself, so it has the program signature,
  `fn(host: H): Result<(), Str>`, and `buri run` runs it. One with a `js` file
  is `entry-not-runnable`, unless the platform ships an `index.html`.

## `web`

`web` is written the same way. Its `main.mjs` starts `main` and implements
`HostLocation`, the address bar, over `location` and `history`:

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

The real file also writes the signal on `popstate`. `WebHost` takes `ui` and
`watch` from the backend and `location` from `main.mjs`, and `index.html` loads
`/main.mjs` and `/main.css`.

`storage` is `web`'s own effect, `Storage` from `web/storage`, which no other
platform offers. `HostStorage` calls an `IndexedDb` struct that `main.mjs`
implements over the browser's IndexedDB, and turns the error the browser throws
into a `StorageError`. [Build a website](../../guides/websites.md#keep-data-across-a-reload)
shows it in use.

`clipboard` is the same: `Clipboard` from `web/clipboard`, which `HostClipboard`
implements over a `SystemClipboard` struct in `main.mjs`.

`timeZone` is too: `TimeZone` from `web/timezone`, which `HostTimeZone`
implements over a `LocalClock` struct in `main.mjs`, asking the browser's
`Date` for the offset.

## The crossing table

What an entry with a `js` file takes and answers, and what a method the file
implements takes and answers, crosses to JavaScript like this:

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

`Result` crosses only as a whole answer, and `null` arrives as `None`.
`Option<Option<T>>` and `Option<()>` don't cross, because `None` and `Some`
would both be `undefined`. Anything else is `type-not-crossable`. A production
struct's `self` arrives as `{}`.

## Effect packages

A custom effect lives in a library under `platform/effect/`, shared by every
platform:

```text
platform/effect/kv/lib.buri           effect Kv, and the functions get and put
platform/effect/kv/testing/lib.buri   TestKv, the test implementation
```

- **Declared anywhere else**, an effect is `effect-outside-effect-directory`.
- **Every effect has a test implementation** in the package's `testing`
  surface, or it's `effect-missing-test-implementation`. Its state, when it
  needs any, lives in `core/platforms/testing/state`, which only an effect's
  testing surface may import.
- **Code calls the wrapper functions**, `kv.get(ctx, ...)`. Only the package
  itself calls the effect's methods.

## Libraries and tags

A library's `platforms` and a tag's `requires` and `forbids` name a repository
platform by label:

```textproto schema=build
library {
    platforms: ["//platform/cloudflare_worker"]
}
```

That library goes only into the worker's outputs. `backends: [JS]` admits every
platform the `JS` backend builds, a repository's own included. A label that
names no `platform` rule is `unknown-platform`.

## Caching and layout

An output's key holds its platform's `BUILD.buri`, `platform.buri`, sources,
`js` files, assets and dependencies, so editing any of them rebuilds the outputs
that use it, and `--watch` watches the same files. A repository platform's
outputs land in `.buri/out/platform/<name>/<package>/`, with the variant after
the name when the output names one. A bundled platform's land in
`.buri/out/<platform>/<package>/`, such as `.buri/out/web/cmd/site/`.
