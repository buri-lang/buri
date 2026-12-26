# The standard library

The standard library ships with the toolchain without listing it in `dependencies`, and every target can import its modules directly.

Run `buri docs <module>` for a module's generated API reference, `buri docs <module>.<item>` for a single item, or `buri docs` to list [every module](../../../../stdlib/src/compiler/standard_library/sources/).

## The purity tiers

Every standard-library function sits in one of three purity tiers ([`language/effects.md`](../language/effects.md)):

| Tier | Signature | Examples |
|---|---|---|
| Pure | No `ctx` parameter | `xs.length()`, `date.weekday(d)`, `v.dot(o)` |
| Deterministic | `ctx` bounded by `Allocator` only | `xs.map(ctx, f)`, `json.stringify(ctx, v)` |
| Effectful | `ctx` bounded by any other effect | `fs.readText(ctx, p)`, `time.now(ctx)` |

Fixed-size operations are pure. Operations whose output size depends on runtime data require `Allocator`.

## Values and control

`Option`, `Result`, `Order`, and the core comparison and operator traits live in the prelude.

| Module | Tier | Summary |
|---|---|---|
| [`core/option`](../../../../stdlib/src/compiler/standard_library/sources/option.buri) | Pure / Allocator | `Option<T>` combinators, lazy defaults (`withDefaultWith`, `orElse`), `flatten`, and `zip`. |
| [`core/result`](../../../../stdlib/src/compiler/standard_library/sources/result.buri) | Pure / Allocator | `Result<T, E>` combinators, `fold`, `errToOption`, and lazy fallbacks. |
| [`core/order`](../../../../stdlib/src/compiler/standard_library/sources/order.buri) | Pure | Composable comparators (`by`, `chain`, `reverseIf`) and primitive orderings (`totalFloat` for total float order). |
| [`core/number`](../../../../stdlib/src/compiler/standard_library/sources/number.buri) | Pure / Allocator | Checked integer arithmetic, Euclidean division, `integerSquareRoot`, `toRadix`, and `toHex`. |
| [`core/bool`](../../../../stdlib/src/compiler/standard_library/sources/bool.buri) | Pure | Boolean helpers and conversions. |
| [`core/math`](../../../../stdlib/src/compiler/standard_library/sources/math.buri) | Pure | Deterministic IEEE-754 math (`fdlibm` transcendentals across all backends), rounding (`roundEven`), and constants. |
| [`core/bits`](../../../../stdlib/src/compiler/standard_library/sources/bits.buri) | Pure | Fixed-width rotates, byte swaps, `popCount`, and leading/trailing zero counts. |

## Collections

All collections are immutable values. `Queue`, `Map`, `Set`, `OrderedMap`, and `OrderedSet` provide `equals` for semantic equality instead of structural `Equal`.

| Module | Cost | Summary |
|---|---|---|
| [`core/list`](../../../../stdlib/src/compiler/standard_library/sources/list.buri) | O(1) index, O(n) copy | `[T]` traversals (`mapResult`, `filterMap`), slicing, sorting, binary search, and numeric reductions. |
| [`core/queue`](../../../../stdlib/src/compiler/standard_library/sources/queue.buri) | O(1) amortized ends | Circular buffer over `[T]` with in-place updates when unshared. |
| [`core/heap`](../../../../stdlib/src/compiler/standard_library/sources/heap.buri) | O(1) `peek`/`push`/`merge`, O(log n) `pop` | Min pairing heap that allows duplicate elements. |
| [`core/map`](../../../../stdlib/src/compiler/standard_library/sources/map.buri) | O(1) expected lookup | Hash map with unspecified iteration order; includes `groupBy`, `indexBy`, and `frequencies`. |
| [`core/set`](../../../../stdlib/src/compiler/standard_library/sources/set.buri) | O(1) expected lookup | Hash set with set algebra and O(n) `distinct` / `distinctBy`. |
| [`core/orderedmap`](../../../../stdlib/src/compiler/standard_library/sources/orderedmap.buri) | O(log n) lookup/insert | Persistent B-tree iterating in key order; supports `range`, `prefix`, `floor`, `ceiling`, and O(n) `fromSorted`. |
| [`core/orderedset`](../../../../stdlib/src/compiler/standard_library/sources/orderedset.buri) | O(log n) lookup/insert | Persistent ordered set with `range`, `floor`, `ceiling`, and set operations. |
| [`core/flags`](../../../../stdlib/src/compiler/standard_library/sources/flags.buri) | O(1), no allocation | `derive Flags` packs structs of up to 64 `Bool` fields into an unsigned integer bitset. |
| [`core/indexset`](../../../../stdlib/src/compiler/standard_library/sources/indexset.buri) | O(1) lookup, O(w) set ops | Dense bitset keyed by a `derive Index` unsigned-integer wrapper struct. |

## Numbers and vectors

| Module | Tier / Cost | Summary |
|---|---|---|
| [`core/simd`](../../../../stdlib/src/compiler/standard_library/sources/simd.buri) | Pure, O(1) | `F32x4` and `I32x4` fixed-width vectors for lane-wise kernels (scalar on JavaScript). |
| [`core/bigint`](../../../../stdlib/src/compiler/standard_library/sources/bigint.buri) | Allocator, O(n) add / O(n*m) mul | Arbitrary-precision signed integers over base-`2^24` limbs (up to ~236,000 digits). |
| [`core/decimal`](../../../../stdlib/src/compiler/standard_library/sources/decimal.buri) | Pure, O(1) | Fixed-point scaled `Int` for money and measurements with banker's rounding (`roundTo`). |

## Text, formats, and codegen

See [proto](./build/proto.md), [tools](./build/tools.md), and [textproto](../guides/textproto.md) for schema and generator workflows.

| Module | Tier | Summary |
|---|---|---|
| [`core/str`](../../../../stdlib/src/compiler/standard_library/sources/str.buri) | Pure / Allocator | Unicode scalar strings (`Str`), searching, formatting, UAX #29 graphemes, UAX #15 normalization, and full case folding. |
| [`core/character`](../../../../stdlib/src/compiler/standard_library/sources/character.buri) | Pure | Scalar classification (`isDigit`, `isPunctuation`, `isPrintable`, `isNewline`) and radix digit conversions. |
| [`core/bytes`](../../../../stdlib/src/compiler/standard_library/sources/bytes.buri) | Pure / Allocator | Strict and lossy UTF-8, hex, Base64/Base64Url, varints, fixed-endian integers, and immutable `Reader`. |
| [`core/json`](../../../../stdlib/src/compiler/standard_library/sources/json.buri) | Pure / Allocator | RFC 8259 `Json` tree (order-preserving objects), `parse`, `stringify*`, and `derive ToJson`/`FromJson` codecs. |
| [`core/csv`](../../../../stdlib/src/compiler/standard_library/sources/csv.buri) | Allocator | Single-pass O(n) RFC 4180 CSV parser and renderer. |
| [`core/compression`](../../../../stdlib/src/compiler/standard_library/sources/compression.buri) | Allocator | Pure-Buri RFC 1951 `deflate`/`inflate` and `gzip`/`gunzip` with CRC-32 validation. |
| [`core/proto`](../../../../stdlib/src/compiler/standard_library/sources/proto.buri) | Pure / Allocator | Protobuf wire-format primitives, packed readers, and `ProtoError`. |
| [`core/proto/any`](../../../../stdlib/src/compiler/standard_library/sources/proto_any.buri) | Pure / Allocator | Generated `google.protobuf.Any` well-known type. |
| [`core/proto/duration`](../../../../stdlib/src/compiler/standard_library/sources/proto_duration.buri) | Pure / Allocator | Generated `google.protobuf.Duration` well-known type. |
| [`core/proto/empty`](../../../../stdlib/src/compiler/standard_library/sources/proto_empty.buri) | Pure / Allocator | Generated `google.protobuf.Empty` well-known type. |
| [`core/proto/field_mask`](../../../../stdlib/src/compiler/standard_library/sources/proto_field_mask.buri) | Pure / Allocator | Generated `google.protobuf.FieldMask` well-known type. |
| [`core/proto/struct`](../../../../stdlib/src/compiler/standard_library/sources/proto_struct.buri) | Pure / Allocator | Generated `google.protobuf.Struct`, `Value`, and `ListValue` well-known types. |
| [`core/proto/timestamp`](../../../../stdlib/src/compiler/standard_library/sources/proto_timestamp.buri) | Pure / Allocator | Generated `google.protobuf.Timestamp` well-known type. |
| [`core/proto/wrappers`](../../../../stdlib/src/compiler/standard_library/sources/proto_wrappers.buri) | Pure / Allocator | Generated `google.protobuf.*Value` wrapper types. |
| [`core/buri/ast`](../../../../stdlib/src/compiler/standard_library/sources/buri_ast.buri) | Allocator | Buri AST data model, `tokenize`, `parse`, and `print` with source-span anchors. |
| [`core/tool`](../../../../stdlib/src/compiler/standard_library/sources/tool.buri) | Allocator / IO | Request, response, and `serve` contract for `tool` rule entry points (`check`, `format`, `generate`). |
| [`core/format`](../../../../stdlib/src/compiler/standard_library/sources/format.buri) | Pure / Allocator | Pretty-printing `Doc` algebra returned by tool `format` entry points. |
| [`core/codegen`](../../../../stdlib/src/compiler/standard_library/sources/codegen.buri) | Allocator / IO | Standalone generator `Request`, `Response`, `Diagnostic`, and `run` over stdin/stdout. |
| [`std/codegen/proto/schema`](../../../../stdlib/src/compiler/standard_library/sources/codegen_proto_schema.buri) | Allocator | Edition 2026 `.proto` schema parser and diagnostics. |
| [`std/codegen/proto`](../../../../stdlib/src/compiler/standard_library/sources/codegen_proto.buri) | Allocator | Emits Buri AST modules and binary/JSON codecs from parsed `.proto` schemas. |
| [`std/codegen/proto/wellknown`](../../../../stdlib/src/compiler/standard_library/sources/codegen_proto_wellknown.buri) | Pure | Bundled `google/protobuf/*.proto` well-known schema sources. |
| [`std/proto`](../../../../stdlib/src/compiler/standard_library/sources/proto_tool.buri) | Allocator | Built-in `proto` build tool wrapping `std/codegen/proto`. |
| [`std/textproto/read`](../../../../stdlib/src/compiler/standard_library/sources/textproto_read.buri) | Allocator | Textproto parser and schema checker producing proto3 JSON. |
| [`std/textproto`](../../../../stdlib/src/compiler/standard_library/sources/textproto_tool.buri) | Allocator | Built-in `textproto` build tool for checking and generating typed values. |

## Time, randomness, hashing, and identifiers

| Module | Tier | Summary |
|---|---|---|
| [`core/time`](../../../../stdlib/src/compiler/standard_library/sources/time.buri) | Pure / `Clock` | Saturating `Duration` (ns), wall-clock `Instant` (ms), `Monotonic` elapsed timing, and `sleep`. |
| [`core/date`](../../../../stdlib/src/compiler/standard_library/sources/date.buri) | Pure / Allocator | Calendar arithmetic, fixed-offset `Zoned` (no tzdata), RFC 3339, and HTTP-date parsing/formatting. |
| [`core/random`](../../../../stdlib/src/compiler/standard_library/sources/random.buri) | Pure / `Random` | Effectful draws (`int`, `float`, `bytes`), deterministic splitmix64 `Generator`, `shuffle`, and `sample`. |
| [`core/hash`](../../../../stdlib/src/compiler/standard_library/sources/hash.buri) | Pure | Non-cryptographic checksums: `fnv1a32`, `fnv1a64`, `crc32c`, and keyed `siphash24`. |
| [`core/uuid`](../../../../stdlib/src/compiler/standard_library/sources/uuid.buri) | Pure / `Entropy` + `Clock` | 16-byte `Uuid` type with RFC 9562 `version4`, time-ordered `version7`, `parse`, and `text`. |

## Secrets

[`core/secret`](../../../../stdlib/src/compiler/standard_library/sources/secret.buri) provides `Secret<T>`, a zero-cost wrapper that masks sensitive values as `***` in `Show` output.

- Wrap values with `secret.of(value)` and unwrap explicitly with `reveal()`.
- Transform wrapped values without revealing them using `map` and `mapCtx`.
- `Secret<T>` omits `Equal`, `Ordered`, `Hash`, `ToJson`, and `FromJson`, and refuses string interpolation so secrets cannot leak into logs or serializers.
- `env.get` and `env.all` return `Secret<Str>`, and keyed primitives in `core/crypto` accept `Secret<[U8]>`.

## Cryptography

[`core/crypto`](../../../../stdlib/src/compiler/standard_library/sources/crypto.buri) provides SHA-256, SHA-512, HMAC-SHA256/512, legacy SHA-1, constant-time comparison (`equalsConstantTime`), OS-backed `Entropy` (`randomBytes`, `token`), ChaCha20-Poly1305 authenticated encryption (`seal`, `open`), and signature verification (`verifyEs256`, `verifyRs256`, `verifyEd25519`).

Signing, key generation, and password hashing are deliberately absent.

## User interfaces

See [user interfaces](../guides/user-interfaces.md) and [websites](../guides/websites.md) for reactive patterns, styling, snapshots, and server rendering.

| Module | Tier | Summary |
|---|---|---|
| [`ui/signal`](../../../../stdlib/src/compiler/standard_library/sources/ui_signal.buri) | `Ui` / `Watch` | Reactive `Signal<T>` cells and derived computations. |
| [`ui/prop`](../../../../stdlib/src/compiler/standard_library/sources/ui_prop.buri) | Pure / `Watch` | `Prop<T>` values (`.Const` or `.Computed`) passed into UI nodes. |
| [`ui/node`](../../../../stdlib/src/compiler/standard_library/sources/ui_node.buri) | `Ui` / `Watch` | Accessible UI elements (`stack`, `text`, `button`, `field`, `toggle`, `picker`, `slider`, `dialog`, `progress`, `disclosure`, `tooltip`) and `describe`. |
| [`ui/shape`](../../../../stdlib/src/compiler/standard_library/sources/ui_shape.buri) | Pure | Vector drawing primitives for `drawing` nodes. |
| [`ui/style`](../../../../stdlib/src/compiler/standard_library/sources/ui_style.buri) | Pure | Typed layout, color, typography, animation, state (`On`), and breakpoint (`At`) styles. |
| [`ui/theme`](../../../../stdlib/src/compiler/standard_library/sources/ui_theme.buri) | Pure | Design tokens, color schemes (`theme.scheme`), and document colors (`theme.page`). |
| [`ui/web`](../../../../stdlib/src/compiler/standard_library/sources/web.buri) | `Allocator` / `Location` + `Ui` | Server-side HTML `render`/`shell`, client `resume`, `route`, `navigate`, and `routeLink`. |

## System, networking, and concurrency

Programs perform effects by passing `ctx` to module functions rather than calling methods on `ctx`. See [web server](../guides/web-server.md) and [concurrency](../guides/concurrency.md) for end-to-end guides.

| Module | Effect / Tier | Summary |
|---|---|---|
| [`core/alloc`](../../../../stdlib/src/compiler/standard_library/sources/alloc.buri) | `Allocator` | `GeneralPurpose`, `FixedBuffer`, `Arena`, and `scoped` arena lifetimes. |
| [`core/io`](../../../../stdlib/src/compiler/standard_library/sources/io.buri) | `Stdin` / `Stdout` / `Stderr` | Line and byte stream readers (`readLine`, `readAll`, `readAllBytes`) and buffered writers. |
| [`core/fs`](../../../../stdlib/src/compiler/standard_library/sources/fs.buri) | `FileSystemRead` / `FileSystemWrite` | Declares split read/write filesystem effects plus `writeAtomic`, `walk`, `removeTree`, and `makeTemporaryDirectory`. |
| [`core/path`](../../../../stdlib/src/compiler/standard_library/sources/path.buri) | Pure / Allocator | Normalized `Path` type, component inspection, safe `join`, and `matchesGlob`. |
| [`core/env`](../../../../stdlib/src/compiler/standard_library/sources/env.buri) | `Environment` | Arguments, `Secret<Str>` environment variables, standard directories, and OS name. |
| [`core/cli`](../../../../stdlib/src/compiler/standard_library/sources/cli.buri) | `Environment` + IO | Declarative CLI spec (`Cli`, `Command`, `Flag`, `Arg`) and `run` with automatic help and version output. |
| [`core/process`](../../../../stdlib/src/compiler/standard_library/sources/process.buri) | `Process` / `Spawn` | Declares `Spawn`; `exit`, `which`, `run`, and non-blocking `start`/`signal`/`wait` without a shell. |
| [`core/net/url`](../../../../stdlib/src/compiler/standard_library/sources/url.buri) | Pure / Allocator | RFC 3986 `Url` parsing, reference `resolve`, percent-encoding, and query encoding. |
| [`core/net/http`](../../../../stdlib/src/compiler/standard_library/sources/http.buri) | `Network` | `Request`/`Response` builders, cookies, forms, and `send` (hybrid X25519MLKEM768 TLS on native). |
| [`core/net/server`](../../../../stdlib/src/compiler/standard_library/sources/server.buri) | `Listen` + `Tasks` + `Sockets` | Native HTTP/1.1, HTTP/2 over TLS, WebSocket upgrades, and graceful `SIGTERM`/`SIGINT` shutdown. |
| [`core/net/websocket`](../../../../stdlib/src/compiler/standard_library/sources/websocket.buri) | `WebSocketClient` + `Sockets` | Cross-platform WebSocket client `connect` sharing `Socket`, `Message`, and `CloseReason` with `core/net/server`. |
| [`core/net/tcp`](../../../../stdlib/src/compiler/standard_library/sources/tcp.buri) | `Tcp` | Native outbound TCP `connect` and `Stream` read/write/close. |
| [`core/tasks`](../../../../stdlib/src/compiler/standard_library/sources/tasks.buri) | `Tasks` (+ `Allocator`) | Structured concurrency (`parallel`, `scope`, `spawn`) and `after`/`cancel` timers. |
| [`core/actor`](../../../../stdlib/src/compiler/standard_library/sources/actor.buri) | `Tasks` | Mailbox-backed stateful `Actor`, `start`, `sendMessage`, and `stop`. |
| [`core/lazy`](../../../../stdlib/src/compiler/standard_library/sources/lazy.buri) | Pure | `load(fn)` splits a function and its exclusive dependencies into a separate chunk on JavaScript platforms. |

## Platforms and testing

See [testing](./build/testing.md) and [platforms](./build/platforms.md) for host contracts, test doubles, and custom platforms.

| Module | Allowed importers | Summary |
|---|---|---|
| [`platform/effect`](../../../../stdlib/src/compiler/standard_library/sources/effect.buri) | Anyone | Core effect declarations (`Allocator`, `Stdout`, `Network`, `Clock`, `Tasks`, `Ui`, and others). |
| [`platform/host`](../../../../stdlib/src/compiler/standard_library/sources/platform_host.buri) | `platform.buri` only | Production host implementations (`HostAllocator`, `HostFileSystem`, and others). |
| [`platform/effect/testing`](../../../../stdlib/src/compiler/standard_library/sources/host_testing.buri) | Test sources only | Deterministic test doubles (`fs()`, `net()`, `clock()`, `tasks()`, `sockets()`, `tcp()`, `entropy()`, and UI snapshot helpers). |
| [`native`](../../../../stdlib/src/platforms/native/platform.buri), [`node`](../../../../stdlib/src/platforms/node/platform.buri), [`web`](../../../../stdlib/src/platforms/web/platform.buri) | Anyone (host types) | Bundled platform host structs (`NativeHost`, `NodeHost`, `WebHost`) and entry declarations. |
| [`web/storage`](../../../../stdlib/src/compiler/standard_library/sources/web_storage.buri) | Anyone (`WebHost` only) | Browser IndexedDB `Storage` effect (`get`, `set`, `delete`, `keys`). |
| [`web/storage/testing`](../../../../stdlib/src/compiler/standard_library/sources/web_storage_testing.buri) | Test sources only | In-memory `TestStorage` double with reload and fault simulation. |
| [`web/clipboard`](../../../../stdlib/src/compiler/standard_library/sources/web_clipboard.buri) | Anyone (`WebHost` only) | Browser `Clipboard` effect (`writeText`). |
| [`web/clipboard/testing`](../../../../stdlib/src/compiler/standard_library/sources/web_clipboard_testing.buri) | Test sources only | `TestClipboard` double that records writes and simulates refusal. |
| [`web/timezone`](../../../../stdlib/src/compiler/standard_library/sources/web_timezone.buri) | Anyone (`WebHost` only) | Browser `TimeZone` effect (`offsetAt`, `local`). |
| [`web/timezone/testing`](../../../../stdlib/src/compiler/standard_library/sources/web_timezone_testing.buri) | Test sources only | `TestTimeZone` double with fixed offsets or custom rules. |
| [`core/testing/assert`](../../../../stdlib/src/compiler/standard_library/sources/assert.buri) | Test sources only | Rich value, collection, ordering, float, and `Result`/`Option` assertions. |
| [`core/testing/check`](../../../../stdlib/src/compiler/standard_library/sources/check.buri) | Test sources only | Fixed-seed property testing (`forAll`, `forAllCtx`) over `core/random`'s `Generator`. |
| [`core/testing/relation`](../../../../stdlib/src/compiler/standard_library/sources/relation.buri) | Test sources only | Bounded finite relational model enumeration (`findWitness`, `checkAll`, `assertAll`) and state-machine seeding (`exploreModels`, `assertExploreModels`). |
| [`core/testing/statemachine`](../../../../stdlib/src/compiler/standard_library/sources/statemachine.buri) | Test sources only | Bounded BFS state-space exploration (`explore`, `exploreExhaustive`, `exploreActions`, `exploreLiveness`, `exploreReduced`, `exploreParallel`, `run`) with fairness, reductions, parallel frontiers, and trace conformance. |
| [`core/platforms/testing/state`](../../../../stdlib/src/compiler/standard_library/sources/platforms_testing_state.buri) | `platform/effect/.../testing` only | Atomic `State<T>` cell (`new`, `read`, `update`) for building custom effect test doubles. |

## What is deliberately not here

- **Struct-of-arrays (`MultiArrayList`):** Requires dependent or row types that [`language/types.md`](../language/types.md) excludes. Define a struct of parallel lists directly.
- **Bulk reclamation outside `alloc.scoped`:** `alloc.scoped` frees in bulk by deep-copying its return value across a known boundary. Standalone `Arena` values have no boundary and act as allocation counters only.
- **Automatic allocator callbacks for list and string rows:** The cost model defines those byte charges without notifying custom `Allocator` implementations.
