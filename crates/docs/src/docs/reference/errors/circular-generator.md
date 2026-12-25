---
title: A generator's tool never builds from its output
message: '`{tool}` is built from {target}, which is the target that runs it'
note: 'the tool reaches back through {path}'
fix: move what the tool needs into a third library, or run the generator from a target the tool does not depend on
reproduction: none
---
# A generator's tool never builds from its output

A generator tool compiles before it runs, so it cannot depend on the target it generates code for.
