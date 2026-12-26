## What it does

Rewrites the six source-derived fields of existing build files (`sources`, `dependencies`, `test.sources`, `test.dependencies`, `testing.sources`, and `testing.dependencies`) from the filesystem and module imports. Preserves rules, `generators`, tags, platforms, visibility, outputs, and comments.

Bare `buri gen` targets `//...` so all packages stay consistent for `gen --check`. Managed lists are sorted and formatted to pass `buri format --check`.

In a package with both a library and a binary, an unlisted file goes to the rule whose entry point reaches it. A file reached by both or neither reports an error. `buri gen` never creates new build files.

`--check` writes nothing and exits `1` if any build file would change.
