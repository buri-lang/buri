---
title: A length of time is a `Duration`
severity: warning
message: this spells the {units} conversion out in integers
note: "`core/time`'s `Duration` is the length itself — `time.milliseconds(n)`, `time.seconds(n)` — and its arithmetic saturates, so a deadline built from one cannot overflow into the past"
fix: build a `Duration` and let the unit live in the type rather than in the name
---
```buri lint code=time-unit-conversion
let IDLE_TIMEOUT_MILLIS: I64 = 30_000;

fn deadlineNanos(startedNanos: I64): I64 {
    startedNanos + IDLE_TIMEOUT_MILLIS * 1_000_000
}
```

Use `core/time` instead (see `buri docs core/time`):

```buri
from "core/time" import * as time;
from "core/time" import { Instant };

fn expired(started: Instant, now: Instant): Bool {
    now.hasPassed(started.plus(time.minutes(5)))
}
```

This rule matches conversion constants like `MILLISECONDS_PER_SECOND` and unit-named counts multiplied by `1000` or `1_000_000`. It ignores names without a time unit.
