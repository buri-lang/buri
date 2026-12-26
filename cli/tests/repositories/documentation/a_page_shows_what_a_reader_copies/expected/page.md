# //lib/shown/lib.buri

Angles, shown the way a reader copies them.

## Functions

*Pure* functions take no context parameter. They cannot allocate, read, write, or observe external state.

### none

```buri sig
fn none(): Float
```

Pure.

No angle at all.

```buri
export fn flat(): Float {
    math.cos(0.0)
}
```

### right

```buri sig
fn right(): Float
```

Pure.

A right angle, in radians.

```buri
/*
# a note
*/
export fn level(): Float {
    math.sin(0.0)
}
```

