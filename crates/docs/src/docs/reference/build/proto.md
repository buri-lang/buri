# Importing a `.proto` schema

Buri compiles edition 2026 `.proto` schemas into in-memory modules without writing generated files to the source tree.

This page defines the schema-to-Buri mapping and wire/JSON behavior. For a walkthrough, read [import a `.proto` schema](../../guides/proto.md).

Import a schema by its repository path, extension included (for example `//lib/proto/address.proto`).

## Declaring the schema

```textproto schema=build
library {
    generators: [{ tool: "proto", inputs: ["address.proto", "demo.proto"] }]
}
```

Write `generators` entries by hand because `buri gen` never modifies them. An unlisted `.proto` file triggers [`unused-source`](../errors/unused-source.md).

- Generated modules belong to the declaring rule and follow normal library boundaries. Re-export public types from `lib.buri`.
- A schema may `import` only schemas declared in the same rule. Share types across packages by re-exporting them from `lib.buri`.
- `unused-import` and `dead-code` skip generated modules.

## Checking

`proto` is a built-in language. `buri build`, `buri test`, `buri lint`, and the language server validate every `.proto` input before generation, reporting errors on the schema span:

- Syntax errors ([`proto-syntax`](../errors/proto-syntax.md))
- Unsupported editions or features
- Unknown or ambiguous types ([`proto-unknown-type`](../errors/proto-unknown-type.md), [`proto-ambiguous-type`](../errors/proto-ambiguous-type.md))
- Duplicate or reserved field numbers and names ([`proto-duplicate-field`](../errors/proto-duplicate-field.md))
- Missing imports ([`proto-unknown-import`](../errors/proto-unknown-import.md)), resolved from the repository root

Invalid schemas never reach the generator. `REPO.buri` may add file extensions for `proto` and nothing else.

## Formatting

`buri format` and your editor format every `.proto` file listed in `inputs` with fixed rules (four-space indents, one statement per line, wrapped `[...]` options, preserved comments) without altering meaning.

```proto
// before
message Point{int32 x=1;int32 y=2 [deprecated=true];}

// after
message Point {
    int32 x = 1;
    int32 y = 2 [deprecated = true];
}
```

## Editions, and only one

Schemas must declare `edition = "2026";`. Buri rejects `syntax = "proto2"`, `syntax = "proto3"`, older editions, and files without an edition header, and prints migration instructions in the diagnostic:

```text
error: `syntax = "proto3"` is not accepted [proto-unsupported-edition]
 --> libs/wire/point.proto:1:1
  |
1 | syntax = "proto3";
  | ^^^^^^^^^^^^^^^^^
  |
  = this reader implements Protobuf Editions. proto2 and proto3 differ from it
    in field presence, in what a default means on the wire, and in whether an
    enum is open
  = fix: migrate it: `edition = "2026";`, drop every `optional` and `required`
    label, and write `[features.field_presence = IMPLICIT]` on the fields that
    had none
```

Wire and JSON behavior is identical across editions 2023, 2024, and 2026.

## Messages, fields, and presence

```proto
edition = "2026";

package example.v1;

message Person {
  string name = 1;
  int32 age = 2 [features.field_presence = IMPLICIT];
  repeated string emails = 3;
  Address home = 4;
}
```

generates:

```text
export struct Person {
  export name: Option<Str>,
  export age: Int,
  export emails: [Str],
  export home: Option<Address>,
}

derive Equal, Show for Person;
```

| Editions construct | Buri type |
|---|---|
| `message` | `struct` with named fields, `derive Equal, Show` |
| Singular `T` (default `EXPLICIT` presence) | `Option<T>` |
| Singular `T` with `features.field_presence = IMPLICIT` | `T` |
| Singular message field | `Option<T>` (always explicit) |
| `repeated T` | `[T]` |
| `map<K, V>` | `OrderedMap<K, V>` |
| `oneof pick { ... }` | `enum Person_Pick`, stored as `Option<Person_Pick>` |
| Nested `message Outer { message Inner {} }` | `Outer` and `Outer_Inner` |
| `enum Colour` | `enum Colour` with verbatim names plus `Unrecognized(Int)` |

### Presence

- Under default `EXPLICIT` presence, `.None` omits the field and `.Some(0)` encodes it.
- Under `features.field_presence = IMPLICIT` (file, message, or field level), the field is a bare `T` and the encoder omits default values.
- Singular message fields are always `Option<T>`.
- Buri rejects `LEGACY_REQUIRED`.

## Names

- Field names convert to protoc's `json_name` (`user_name` becomes `userName` in Buri and JSON).
- Buri keywords gain a trailing underscore in Buri (`type` becomes `type_`), while keeping their original JSON name.
- Nested types and `oneof` enums flatten with an underscore (`Everything_Note`, `Everything_Contact`).

## Scalars

| Protobuf | Buri | Notes |
|---|---|---|
| `int32`, `int64`, `sint32`, `sint64`, `uint32`, `uint64` | `Int` | |
| `fixed32`, `fixed64`, `sfixed32`, `sfixed64` | `Int` | |
| `double`, `float` | `Float` | `float` rounds to binary32 on encode |
| `bool` | `Bool` | |
| `string` | `Str` | Must be valid UTF-8 on the wire |
| `bytes` | `[U8]` | |

`Int` is 64-bit on every backend (`BigInt` on JavaScript, [`core/number`](../standard-library.md)), so 64-bit fields round-trip without precision loss. Unsigned 64-bit values above `2^63 - 1` map to the two's-complement negative `Int` (for example `18446744073709551615` is `-1`) and re-encode as unsigned in both wire and JSON formats.

Negative `int32` and `int64` values encode as ten-byte varints. Use `sint32` or `sint64` for frequently negative values to get zigzag encoding.

## Enums

```proto
enum Shade {
  SHADE_UNSPECIFIED = 0;
  LIGHT = 1;
  DARK = 2;
}
```

generates:

```text
export enum Shade {
  SHADE_UNSPECIFIED,
  LIGHT,
  DARK,
  Unrecognized(Int),
}
```

- Enum value names stay verbatim to match proto3 JSON.
- The first value must be `0`.
- Editions enums are `OPEN`, so every enum includes `Unrecognized(Int)` (or `Unrecognized_` if the schema already defines `Unrecognized`). Unrecognized values serialize as numbers in JSON.
- Buri rejects `features.enum_type = CLOSED`.

## `oneof`

```proto
message Everything {
  oneof contact {
    string phone = 60;
    Address office = 61;
  }
}
```

generates:

```text
export enum Everything_Contact {
  Phone(Str),
  Office(Address),
}

export struct Everything {
  export contact: Option<Everything_Contact>,
}
```

A `oneof` tracks presence: `.Some(.Phone(""))` writes the empty string, and `.None` writes nothing.

## Maps

```proto
message Inventory {
  map<string, int32> counts = 1;
  map<uint64, Address> sites = 2;
}
```

generates:

```text
export struct Inventory {
  export counts: OrderedMap<Str, Int>,
  export sites: OrderedMap<Int, Address>,
}
```

Keys may be any integer type, `bool`, or `string`. Values may be any type except another map. [`core/orderedmap`](../standard-library.md) iterates in sorted key order, keeping wire bytes deterministic and equality order-independent.

- Wire: length-delimited `{1: key, 2: value}` entries in key order; duplicate keys take the last value.
- JSON: object keyed by stringified keys (`{"counts":{"a":1}}`, `{"sites":{"18446744073709551615":{}}}`); empty maps are omitted.

## What comes with each type

Each message `M` exports:

```text
defaultM(): M                                    every field at its proto3 default
encodeM(ctx, M): [U8]                            the wire format
writeM(ctx, [U8], M): [U8]                       the same, appended to a buffer
sizeM(M): Int                                    how many bytes encodeM writes
decodeM(ctx, [U8]): Result<M, ProtoError>
encodeMJson(ctx, M): Result<Json, ProtoError>   the proto3 JSON mapping
decodeMJson(ctx, Json): Result<M, ProtoError>
decodeMJsonAt(ctx, Json, path): Result<M, ProtoError>
```

Each enum `E` exports `encodeE(E): Int`, `decodeE(Int): E`, `encodeEJson(E): Json`, and `decodeEJson(Json, path): Result<E, ProtoError>`.

See [the guide](../../guides/proto.md#use-the-types) for `defaultM` usage and [`core/proto`](../standard-library.md) for `ProtoError`.

## The wire format

Encoding follows standard proto3 with these rules:

- Unset explicit fields and default-valued `IMPLICIT` fields are omitted, so `defaultM()` encodes to zero bytes.
- Repeated numeric fields default to `PACKED` (`features.repeated_field_encoding = EXPANDED` writes one tag per element). Readers accept both.
- Readers drop unknown fields and fields with impossible wire types, so re-encoding a newer message drops unknown fields.
- Duplicate singular fields (including messages) take the last occurrence.
- Readers reject wire types 3 and 4 (proto2 groups).
- Fields serialize in schema order for deterministic output.

## The JSON mapping

`encodeMJson` implements proto3 JSON:

- 64-bit integers write as strings; readers accept strings or numbers and reject out-of-range strings.
- `NaN`, `Infinity`, and `-Infinity` write as strings.
- `bytes` encodes as padded base64.
- Enums write as value names; readers accept numbers and map unknown values to `0`.
- `oneof` cases inline into the enclosing object (`{"phone":"9"}`). Setting two cases of one `oneof` is an error.
- Writers omit unset fields, default `IMPLICIT` fields, and empty repeated fields. Readers treat `null` as absent and ignore unknown members.
- Members serialize in schema order with `oneof` cases last.
- Errors report JSON paths such as `$.home.city`, `$.times[1]`, and `$.spans.b` ([`core/json`](../standard-library.md)).

`encodeMJson` returns `.Err(.Unwritable { path, reason })` for values proto3 JSON cannot represent:

```text
.Err(.Unwritable { path: "$.timeout", reason: "seconds outside ±315576000000" })
```

- `Duration` outside `±315576000000` seconds, with `nanos` outside `±999,999,999`, or with mismatched signs
- `Timestamp` outside years `0001` to `9999`, or with `nanos` outside `0` to `999,999,999`
- `FieldMask` paths without a round-tripping lowerCamelCase form (such as `fooBar`, `foo__bar`, or `foo_3_bar`)
- `Value` holding `NaN` or an infinity

Binary encoders cannot fail and return `[U8]`.

## Well-known types

Import `google/protobuf` schemas directly without vendoring them:

```proto
import "google/protobuf/duration.proto";

message Job {
  google.protobuf.Duration timeout = 1;
}
```

| Import | Module | Types |
|---|---|---|
| `google/protobuf/any.proto` | `core/proto/any` | `Any` |
| `google/protobuf/duration.proto` | `core/proto/duration` | `Duration` |
| `google/protobuf/empty.proto` | `core/proto/empty` | `Empty` |
| `google/protobuf/field_mask.proto` | `core/proto/field_mask` | `FieldMask` |
| `google/protobuf/struct.proto` | `core/proto/struct` | `Struct`, `Value`, `Value_Kind`, `ListValue`, `NullValue` |
| `google/protobuf/timestamp.proto` | `core/proto/timestamp` | `Timestamp` |
| `google/protobuf/wrappers.proto` | `core/proto/wrappers` | `DoubleValue`, `FloatValue`, `Int64Value`, `UInt64Value`, `Int32Value`, `UInt32Value`, `BoolValue`, `StringValue`, `BytesValue` |

A repository file at the same path overrides the bundled schema.

Special JSON forms:

| Type | JSON representation |
|---|---|
| `Duration` | `"1.500s"` (3, 6, or 9 fractional digits when non-zero) |
| `Timestamp` | `"1970-01-01T00:00:10.500Z"` (RFC 3339 UTC; readers accept offsets and require uppercase `T`/`Z`) |
| `FieldMask` | `"foo,barBaz"` (comma-separated lowerCamelCase paths) |
| `Struct`, `ListValue` | JSON object and array |
| `Value` | Underlying JSON value (`null` is `NullValue`) |
| Wrappers | Wrapped value (`"7"` for `Int64Value`; `null` is absent) |

`Any` encodes as its two fields `{"typeUrl": "...", "value": "..."}` with base64 `value` rather than `@type` inlining. Decode `detail.value` with the expected message decoder:

```text
let inner = decodeErrorInfo(ctx, detail.value)?;
```

## What is not supported

Buri rejects these constructs with `proto-unsupported`:

| Construct | Reason |
|---|---|
| `service`, `rpc` | Generates data types only, not RPC stubs |
| `extend`, `extensions` | Generated structs cannot hold external extension fields |
| `group` | Removed in proto3; use a nested `message` |
| `optional`, `required` labels | Replaced by `features.field_presence` in Editions |
| `import public` | Would make a module's surface depend on another file |
| `syntax = "proto2"`, `syntax = "proto3"`, editions before 2026 | See [Editions, and only one](#editions-and-only-one) |
| `features.field_presence = LEGACY_REQUIRED` | Incompatible with cross-version compatibility |
| `features.enum_type = CLOSED` | Generated structs do not retain unknown fields |
| `features.message_encoding = DELIMITED` | Group wire encoding |
| `features.utf8_validation = NONE` | `Str` requires UTF-8; use `bytes` instead |
| `features.json_format = LEGACY_BEST_EFFORT` | Only standard Editions JSON mapping is supported |
| `option features = { ... }` | Use individual feature options instead |

The reader ignores `features.enforce_naming_style`, `features.default_symbol_visibility`, and other `option` statements. It reads `reserved` only to reject collisions. Write imports relative to the repository root:

```proto
import "lib/proto/address.proto";
```

## Caching

Schema contents enter the declaring rule's `generate` action key, so editing a `.proto` file rebuilds only its dependents. See [hermeticity](./hermeticity.md).
