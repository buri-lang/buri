# Tutorial: a small program, end to end

Build `convert`, a command-line length converter with two libraries, a binary, and tests.

Complete [Your first program](./first-program.md) first so you have `buri` installed and working.

```text
$ buri run //apps/convert -- 26.2 mi km
26.2 mi = 42.16 km
```

## 1. The repository

Create the directory layout:

```text
$ mkdir -p convert/libs/units/test convert/libs/convert/test convert/apps/convert
$ cd convert
```

Write `REPO.buri` to mark the repository root for `//` labels and imports:

```textproto schema=repo
# The repository root. Its presence is what `//` resolves against.
lint {
    check_during_build: true
    fail_on_finding: true
}
```

## 2. The library that knows about lengths

Write `libs/units/BUILD.buri` to declare the package, its sources, tests, and visibility:

```textproto schema=build
library {
    sources: ["units.buri"]
    visibility: ["//libs/convert"]

    test {
        sources: ["test/units.buri"]
    }
}
```

Write `libs/units/units.buri` with the pure conversion logic and formatting:

```buri repo=cli/tests/tutorial package=//libs/units
from "core/math" import * as math;
from "core/str" import * as str;
from "platform/effect" import { Allocator };

derive Equal, Show for Unit;
/// A length unit. Every conversion goes through metres.
export enum Unit {
    Metres,
    Kilometres,
    Miles,
    Feet,
}

derive Equal, Show for Quantity;
/// A number with its unit attached, so the two cannot drift apart.
export struct Quantity {
    export amount: Float,
    export unit: Unit,
}

derive Equal, Show for ParseError;
/// Each variant carries the word, so a caller can say which one was wrong.
export enum ParseError {
    NotANumber(Str),
    UnknownUnit(Str),
}

export fn parseUnit(word: Str): Result<Unit, ParseError> {
    match (word) {
        "m" => .Ok(.Metres),
        "km" => .Ok(.Kilometres),
        "mi" => .Ok(.Miles),
        "ft" => .Ok(.Feet),
        other => .Err(.UnknownUnit(other)),
    }
}

/// Two words in, a quantity out. `?` gives up on the first failure and hands
/// the caller its error, which is why both lines read as if nothing could go
/// wrong.
export fn parseQuantity(amount: Str, unit: Str): Result<Quantity, ParseError> {
    let n = amount.toFloat().okOr(ParseError.NotANumber(amount))?;
    let u = parseUnit(unit)?;
    .Ok(Quantity { amount: n, unit: u })
}

impl Unit {
    // Exported to the rest of this library and withheld by lib.buri, so it is
    // invisible outside //libs/units.
    export fn metres(self): Float {
        match (self) {
            .Metres => 1.0,
            .Kilometres => 1000.0,
            .Miles => 1609.344,
            .Feet => 0.3048,
        }
    }

    export fn symbol(self): Str {
        match (self) {
            .Metres => "m",
            .Kilometres => "km",
            .Miles => "mi",
            .Feet => "ft",
        }
    }
}

impl Quantity {
    /// No `ctx`, so converting a length cannot read, print or allocate.
    export fn into(self, unit: Unit): Quantity {
        Quantity {
            amount: self.amount * self.unit.metres() / unit.metres(),
            unit: unit,
        }
    }

    /// `Allocator` and nothing else: building a `Str` allocates, and that is all
    /// this does.
    export fn format<C: Allocator>(self, ctx: C): Str {
        let rounded = math.round(self.amount * 100.0) / 100.0;
        str.format(ctx, "${rounded} ${self.unit.symbol()}")
    }
}
```

Write `libs/units/lib.buri` to define the library's public surface (names omitted here stay private to the package):

```buri repo=cli/tests/tutorial package=//libs/units
//! The public surface of //libs/units. `metres` is exported by units.buri and
//! withheld here, so it is visible inside this library and nowhere else.

from "//libs/units/units.buri" export {
    format, into, ParseError, parseQuantity, parseUnit, Quantity, symbol, Unit,
};
```

Write `libs/units/test/units.buri` to test the library through its public label:

```buri repo=cli/tests/tutorial package=//libs/units role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
from "//libs/units" import { ParseError, parseQuantity, Quantity, Unit };

test "two words make a quantity" {
    let marathon = assert.ok(parseQuantity("26.2", "mi"));
    assert.equal(marathon, Quantity { amount: 26.2, unit: Unit.Miles });
}

test "a word that names no unit comes back with the word" {
    assert.equal(
        assert.err(parseQuantity("1", "furlong")),
        ParseError.UnknownUnit("furlong"),
    );
}

test "a marathon is 42.16 kilometres, to two places" {
    let ctx = context {
        Allocator: alloc(),
    };
    let marathon = Quantity { amount: 26.2, unit: Unit.Miles };
    assert.equal(marathon.into(.Kilometres).format(ctx), "42.16 km");
}
```

Run the unit tests:

```text
$ buri test //libs/units
3 passed, 0 failed, 0 skipped (0.5s)
```

## 3. The second library: the command line

Write `libs/convert/BUILD.buri` and declare a dependency on `//libs/units`:

```textproto schema=build
library {
    sources: ["convert.buri"]
    dependencies: ["//libs/units"]
    visibility: ["//apps/convert"]

    test {
        sources: ["test/convert.buri"]
    }
}
```

Write `libs/convert/convert.buri`. Only `run` takes an effect context; the parsing helpers stay pure:

```buri repo=cli/tests/tutorial package=//libs/convert
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "platform/effect" import { Allocator, Environment, Stdout };
from "//libs/units" import { ParseError, parseQuantity, parseUnit, Quantity, Unit };

derive Equal, Show for Request;
/// One conversion to perform.
export struct Request {
    export quantity: Quantity,
    export target: Unit,
}

derive Equal, Show for ConvertError;
/// Everything that can go wrong between the command line and the answer.
export enum ConvertError {
    Usage,
    Bad(ParseError),
    CouldNotPrint,
}

impl ConvertError {
    /// No `ctx`: every arm is a literal, and a literal allocates nothing.
    export fn message(self): Str {
        match (self) {
            .Usage => "usage: convert <amount> <from> <to>",
            .Bad(.NotANumber(_)) => "the amount is not a number",
            .Bad(.UnknownUnit(_)) => "the units are m, km, mi and ft",
            .CouldNotPrint => "could not write to standard output",
        }
    }
}

/// //libs/units has its own error type, and `?` does not convert between error
/// types, so the conversion is written once here.
fn bad(e: ParseError): ConvertError {
    ConvertError.Bad(e)
}

/// Three words in, a request out. No `ctx`, so this cannot read the command
/// line itself — it is handed the words.
export fn parseRequest(words: [Str]): Result<Request, ConvertError> {
    match (words) {
        [amount, source, target] => {
            let quantity = parseQuantity(amount, source).mapErr(bad)?;
            let unit = parseUnit(target).mapErr(bad)?;
            .Ok(Request { quantity: quantity, target: unit })
        },
        _ => .Err(.Usage),
    }
}

/// The line the program prints.
export fn describe<C: Allocator>(ctx: C, request: Request): Str {
    let before = request.quantity.format(ctx);
    let after = request.quantity.into(request.target).format(ctx);
    str.format(ctx, "${before} = ${after}")
}

/// The edge: the one function here that reads the world and writes to it.
export fn run<C: Allocator + Environment + Stdout>(ctx: C): Result<(), ConvertError> {
    let request = parseRequest(env.arguments(ctx))?;
    io.println(ctx, describe(ctx, request)).mapErr(fn(e) => ConvertError.CouldNotPrint)
}
```

Write `libs/convert/lib.buri`:

```buri repo=cli/tests/tutorial package=//libs/convert
//! The public surface of //libs/convert.

from "//libs/convert/convert.buri" export {
    ConvertError, describe, message, parseRequest, Request, run,
};
```

## 4. A test that hands `run` a world of our own

Test `run` without a mocking framework by implementing `Environment` on a local struct. Write `libs/convert/test/convert.buri`:

```buri repo=cli/tests/tutorial package=//libs/convert role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Environment, Stdout };
from "platform/effect/testing" import { alloc, stdout };
from "//libs/convert" import { ConvertError, parseRequest, run };

/// A test double for `Environment`: an ordinary struct with the effect's methods, and
/// nothing but `args` doing any work.
struct FixedArgs {
    words: [Str],
}

impl Environment for FixedArgs {
    fn variable(self, name: Str): Option<Str> {
        .None
    }

    fn arguments(self): [Str] {
        self.words
    }

    fn currentDirectory(self): Str {
        "/"
    }

    fn allVariables(self): [(Str, Str)] {
        []
    }

    fn operatingSystemName(self): Str {
        "test"
    }
}

test "too few words is a usage error" {
    assert.equal(assert.err(parseRequest(["1", "km"])), ConvertError.Usage);
}

test "an unknown unit has a line for the user" {
    assert.equal(
        assert.err(parseRequest(["1", "mi", "furlong"])).message(),
        "the units are m, km, mi and ft",
    );
}

test "run reads its arguments and prints one line" {
    let out = stdout();
    let ctx = context {
        Allocator: alloc(),
        Environment: FixedArgs { words: ["10", "km", "mi"] },
        Stdout: out,
    };
    assert.ok(run(ctx));
    assert.equal(out.captured(), "10.0 km = 6.21 mi\n");
}
```

Run the full test suite:

```text
$ buri test
6 passed, 0 failed, 0 skipped (0.2s, 3 cached)
```

The three cached tests come from `//libs/units`, which did not change.

## 5. The binary

Write `apps/convert/BUILD.buri` (binaries have no `visibility` field because nothing can depend on them):

```textproto schema=build
binary {
    dependencies: ["//libs/convert"]
}
```

Write `apps/convert/main.buri` to wire the default `node` platform host into `run`:

```buri repo=cli/tests/tutorial package=//apps/convert role=entry
from "node" import { NodeHost };
from "platform/effect" import { Allocator, Environment, Stdout };
from "//libs/convert" import { run };

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Environment: host.env,
        Stdout: host.stdout,
    };

    match (run(ctx)) {
        .Ok(_) => .Ok(()),
        .Err(e) => .Err(e.message()),
    }
}
```

Run the binary:

```text
$ buri run //apps/convert -- 26.2 mi km
26.2 mi = 42.16 km
$ buri run //apps/convert -- 100 ft m
100.0 ft = 30.48 m
$ buri run //apps/convert -- 5 km ft
5.0 km = 16404.2 ft
```

## 6. Format and lint the whole repository

Format the repository with `buri format` and run static checks with `buri lint`:

```text
$ buri format
$ buri lint
no findings
```

## Where to go next

- [The build system](../guides/build-system.md): packages, labels, dependencies, and visibility.
- [Testing](../guides/testing.md): fixtures, fault plans, and `platform/effect/testing`.
- [Restricting effects](../guides/effects.md): handing a callee a narrower effect context.
- [The standard library](../reference/standard-library.md): `core/*` modules and their purity tiers.
