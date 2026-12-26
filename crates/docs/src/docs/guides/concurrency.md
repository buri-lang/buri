# Tasks and actors

Use `core/tasks` for parallel and background work, and `core/actor` for state that outlives a single call.

## Running work in parallel

```buri run
from "core/io" import * as io;
from "core/str" import * as str;
from "core/tasks" import * as tasks;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout, Tasks };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        Tasks: host.tasks,
    };
    let sizes = tasks.parallel(ctx, ["alpha", "be", "gamma"], fn(c, index, word) => {
        str.format(c, "${index}:${word.length()}")
    });
    let _ = io.println(ctx, sizes.join(ctx, " ")).ignore();
    .Ok(())
}
```

```stdout
0:5 1:2 2:5
```

`tasks.parallel` returns results in input order and passes each item's index to the callback. Every task finishes before `parallel` returns.

Each task receives the caller's full context `c` as a parameter because lambdas cannot capture effect-carrying values ([effects](../language/effects.md)).

| Backend | Behavior |
|---|---|
| JavaScript | Starts and awaits tasks together; I/O overlaps, CPU work runs on one thread |
| Native | Runs each task on its own OS thread; both I/O and CPU work overlap |

## Background work with `scope` and `spawn`

Use `tasks.scope` and `tasks.spawn` for long-lived or background tasks like open sockets and retries. `scope` returns once its body and every spawned task finish.

```buri run
from "core/io" import * as io;
from "core/tasks" import * as tasks;
from "core/time" import * as time;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Clock, Stdout, Tasks };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Clock: host.clock,
        Stdout: host.stdout,
        Tasks: host.tasks,
    };
    let _ = tasks.scope(ctx, fn(c, here) => {
        tasks.spawn(c, here, fn(c2) => {
            let _ = time.sleep(c2, time.milliseconds(5));
            let _ = io.println(c2, "the timer fired").ignore();
            ()
        })
    });
    let _ = io.println(ctx, "the scope is closed").ignore();
    .Ok(())
}
```

```stdout
the timer fired
the scope is closed
```

- `Scope` holds no context, so lambdas can capture it and handlers can spawn tasks into it later.
- Libraries expose a function to run; applications open the scope and spawn it.
- Spawned tasks stop cooperatively when their body returns. An abort exits the whole process ([effects](../language/effects.md)).
- Native builds run spawned tasks immediately on separate threads. JavaScript builds and `TestTasks` run the body first, then run spawned tasks in rounds until none remain.

## Timers with `after` and `cancel`

`tasks.after` schedules a function after a `Duration` and returns a handle you can pass to `tasks.cancel`. Both require only `Tasks` and need no scope.

```buri run
from "core/io" import * as io;
from "core/tasks" import * as tasks;
from "core/time" import * as time;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout, Tasks };

fn tick<C: Stdout + Tasks>(ctx: C, n: Int): () {
    let _ = io.println(ctx, "tick ${n}").ignore();
    if (n < 3) {
        let _ = tasks.after(ctx, time.milliseconds(10), fn(c) => tick(c, n + 1));
        ()
    } else {
        ()
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        Tasks: host.tasks,
    };
    let never = tasks.after(ctx, time.milliseconds(5), fn(c) => {
        io.println(c, "never").ignore()
    });
    let _ = tasks.cancel(ctx, never);
    let _ = tasks.after(ctx, time.milliseconds(5), fn(c) => tick(c, 1));
    let _ = io.println(ctx, "main returned").ignore();
    .Ok(())
}
```

```stdout
main returned
tick 1
tick 2
tick 3
```

The callback receives the context passed to `after`. Schedule a periodic tick by calling `after` again inside the callback.

Pending timers keep the program alive after `main` returns `.Ok`. Returning `.Err`, aborting, or calling `exitWith` exits immediately.

On JavaScript, timers use `setTimeout`. On native, timers fire on `main`'s thread while it waits or after `main` returns.

## Actors

An actor pairs an initial state with a `step` function and an optional `onStop` hook. Two enums define its request and response protocol.

```buri name=books
from "core/actor" import { Actor, Stepped };
from "core/io" import * as io;
from "platform/effect" import { Allocator, Stdout, Tasks };

enum Ledger {
    Record(Int),
    Total,
}

enum Entered {
    Recorded,
    Cents(Int),
}

fn ledger<C: Allocator + Stdout + Tasks>(): Actor<C, Int, Ledger, Entered> {
    Actor {
        state: 0,
        step: fn(c, total, message) => {
            match (message) {
                .Record(cents) => Stepped { state: total + cents, answer: .Recorded },
                .Total => Stepped { state: total, answer: .Cents(total) },
            }
        },
        onStop: .Some(fn(c, total) => {
            let _ = io.println(c, "closed at ${total}").ignore();
            ()
        }),
    }
}
```

`step` returns a `Stepped` value containing the next state and the reply. The actor's `C` bound constrains what `step` and `onStop` can do, fixed at `actor.start` ([effects and capabilities](./effects.md)).

Each mailbox holds 64 messages. Keep a step's self-sends at 64 or fewer because the mailbox only drains after the current step finishes.

## Sending messages and stopping

```buri run use=books
from "core/actor" import * as actor;
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        Tasks: host.tasks,
    };
    let books = actor.start(ctx, ledger());
    let _ = books.sendMessage(ctx, .Record(450)).ignore();
    let _ = books.sendMessage(ctx, .Record(1905)).ignore();
    let running = match (books.sendMessage(ctx, .Total)) {
        .Ok(.Cents(n)) => n,
        .Ok(_other) => 0,
        .Err(_gone) => 0,
    };
    let _ = io.println(ctx, "running total ${running}").ignore();
    let _ = books.stop(ctx).ignore();
    let after = books.sendMessage(ctx, .Record(1));
    let _ = io.println(ctx, "after stop: ${after.isErr()}").ignore();
    .Ok(())
}
```

```stdout
running total 2355
closed at 2355
after stop: true
```

`actor.start` returns an `Address`. An address holds no context, so lambdas and handlers can capture it.

`sendMessage` posts a message, drains the mailbox on the caller's task until its reply is ready, and returns the reply. `stop` closes the mailbox, drops queued messages, and runs `onStop` once with the final state.

```buri
from "core/actor" import { SendError };

export fn shown(answer: Result<Int, SendError>): Str {
    match (answer) {
        .Ok(_count) => "answered",
        .Err(.Stopped) => "the actor was stopped",
        .Err(.TimedOut) => "waited thirty seconds and gave up",
        .Err(.WouldDeadlock) => "sent from the actor's own step",
    }
}
```

- Concurrent senders wait for the active step to finish, or fail with `.Err(.TimedOut)` after 30 seconds (or immediately if no task can make progress).
- Sending to an actor from its own step queues the message for the active loop and returns `.Err(.WouldDeadlock)`.
- Stopping an actor from its own step closes the mailbox immediately, returns `.Ok(())`, and runs `onStop` when the step finishes.

## Testing

Test an actor's logic directly by calling its `step` function with a test context.

```buri role=test use=books
from "core/testing/assert" import * as assert;
from "platform/effect/testing" import { alloc, stdout, tasks };

test "a recorded amount is added to the running total" {
    let ctx = context {
        Allocator: alloc(),
        Stdout: stdout(),
        Tasks: tasks(),
    };
    let step = ledger().step;
    assert.equal(step(ctx, 450, .Record(1905)).state, 2355);
}
```

Use `platform/effect/testing`'s `tasks()` double (`anyOrder()`, `seed(n)`, `everyOrder()`) to control task and scope scheduling deterministically ([testing your code](./testing.md)).

## Next

- [Build a web server](./web-server.md) for `Listen`, `Sockets`, and actors behind request handlers.
- [Effects and capabilities](./effects.md) for capability bounds and contexts.
- [The standard library](../reference/standard-library.md) for `core/tasks` and `core/actor` references.
