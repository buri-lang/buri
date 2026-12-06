---
title: A length of time is a `Duration`
severity: warning
message: this spells the {units} conversion out in integers
note: "`core/time`'s `Duration` is the length itself — `time.milliseconds(n)`, `time.seconds(n)` — and its arithmetic saturates, so a deadline built from one cannot overflow into the past"
fix: build a `Duration` and let the unit live in the type rather than in the name
---
An `I64` of milliseconds carries its unit only in its name, and every
conversion is a hand-written multiply that can drop, double or overflow the
unit unnoticed:

```buri lint code=time-unit-conversion
let IDLE_TIMEOUT_MILLIS: I64 = 30_000;

fn deadlineNanos(startedNanos: I64): I64 {
    startedNanos + IDLE_TIMEOUT_MILLIS * 1_000_000
}
```

Use `core/time` instead:

```buri
from "core/time" import * as time;
from "core/time" import { Instant };

fn expired(started: Instant, now: Instant): Bool {
    now.hasPassed(started.plus(time.minutes(5)))
}
```

- Constructors: `seconds`, `milliseconds`, `microseconds`, `nanoseconds`,
  `minutes`, `hours`.
- Arithmetic: `add`, `subtract`, `multiply`, `negate`, `abs`.
- Readers: `nanoseconds()`, `milliseconds()` and the rest, in any unit.

You never need a conversion factor. Two things come with the type:

- **The arithmetic saturates.** An oversized length becomes the largest length,
  not a negative one, so a deadline can't overflow into the past.
- **The unit is in the type.** `Duration` and `Instant` differ on purpose: a
  length plus a point is a point, two points make a length, and adding two
  points is a type error.

The rule fires on constants named as conversions, like
`NANOSECONDS_PER_MILLISECOND` or `MILLISECONDS_PER_SECOND`, and on a count
whose name says its unit multiplied by a thousand or a million in place, such as
`retrySeconds * 1000`. A factor beside a name with no unit is left alone, since
parts per million is a real thing.
