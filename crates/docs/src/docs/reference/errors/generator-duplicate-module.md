---
title: A generated module's name is unique
message: '`{module}` is a module of this rule already'
fix: give the generated module a name the package does not already declare
reproduction: none
---
# A generated module's name is unique

A generated module cannot share a name with another generator output or a source file in the same package. Schema input files such as `point.proto` do not count as collisions.
