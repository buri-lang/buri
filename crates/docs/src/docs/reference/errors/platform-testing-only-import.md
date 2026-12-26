---
title: Only an effect's testing surface keeps state
message: this module is only for an effect's test implementation
label: importable only from platform/effect/**/testing
note: core/platforms/testing/state may be imported only from a module under platform/effect/ with a testing segment
fix: keep the state in the effect's testing surface, and import the test implementation it exports
---
# Only an effect's testing surface keeps state

```text
error: this module is only for an effect's test implementation [platform-testing-only-import]
```

```buri fail code=platform-testing-only-import role=test
from "core/platforms/testing/state" import * as state;
```

Import an effect's test helper instead, such as `kv()` from `//platform/effect/kv/testing`.
