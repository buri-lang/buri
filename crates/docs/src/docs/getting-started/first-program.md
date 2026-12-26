# Your first program

Create a Buri repository, run its tests, edit its library, and run the updated binary.

Install `buri` on your `PATH` first using [Installing](./installing.md).

## Create the repository

```text
$ buri init hello-buri
wrote REPO.buri
wrote .gitignore
wrote libs/greeting/BUILD.buri
wrote libs/greeting/lib.buri
wrote libs/greeting/greeting.buri
wrote libs/greeting/test/greeting.buri
wrote apps/hello/BUILD.buri
wrote apps/hello/main.buri
wrote .agents/skills/buri-language/SKILL.md
wrote .agents/skills/buri-types/SKILL.md
wrote .agents/skills/buri-build/SKILL.md
wrote .agents/skills/buri-testing/SKILL.md
wrote .agents/skills/buri-cli/SKILL.md
```

Move into the new directory:

```text
$ cd hello-buri
```

## Look at what it wrote

`REPO.buri` marks the repository root for `//` labels and imports. `libs/greeting/` defines a library with its sources and tests in `BUILD.buri`. `apps/hello/main.buri` runs on the default `node` platform and builds a `context` with only `Allocator` and `Stdout`:

```buri repo=crates/docs/src/docs/init package=//apps/hello role=entry
from "core/io" import * as io;
from "node" import { NodeHost };
from "platform/effect" import { Allocator, Stdout };
from "//libs/greeting" import { greeting };

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };

    match (io.println(ctx, greeting())) {
        .Ok(_) => .Ok(()),
        .Err(_) => .Err("could not write to standard output"),
    }
}
```

## Test it and run it

```text
$ buri test
1 passed, 0 failed, 0 skipped (0.4s)
$ buri run //apps/hello
hello world
```

## Make the greeting ours

Edit `libs/greeting/greeting.buri` to return a new string:

```buri
/// The greeting this repository was born with.
export fn greeting(): Str {
    "hello, Buri"
}
```

Run the tests:

```text
$ buri test
FAIL //libs/greeting  test/greeting.buri  "the greeting"
  assert.equal failed
    actual:   "hello, Buri"
    expected: "hello world"
  --> libs/greeting/test/greeting.buri:7:1

0 passed, 1 failed, 0 skipped (0.3s)
```

## Make the test agree

Update the assertion in `libs/greeting/test/greeting.buri` to expect `"hello, Buri"`:

```text
    assert.equal(greeting(), "hello, Buri");
```

Re-run the tests and the binary:

```text
$ buri test
1 passed, 0 failed, 0 skipped (0.5s)
$ buri run //apps/hello
hello, Buri
```

## Next

Follow [Tutorial: a small program, end to end](./tutorial.md) to build a multi-library CLI from scratch.
