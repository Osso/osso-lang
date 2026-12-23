# Runtime

How values work at run time. The contract is in [compiler.md](../specs/compiler.md); the source is in `runtime/`.

## Values

Every value is one 64-bit word that describes itself:

| Low bits | Meaning |
|---|---|
| `...1` | A small int in the upper 63 bits |
| `..10` | A value without data, such as `true`, `()` or `Tree::Leaf`: type in the upper 32 bits, variant in bits 2 to 31 |
| `..00` | A pointer to an object with a reference count |

Consequences:

- Generic code has one copy. It needs no hidden type arguments to copy, drop, compare or show a value.
- A trait value is the value itself. A trait call finds the method from the type in the value.
- A `num` that is an integer has the form of an `int`, so that conversion does nothing. Equal numbers always have the same form.
- A fallible value is the plain value on success, and an `Err` record on failure.
- A `float` is an object. This makes float arithmetic in dev builds slow; release builds can specialize it.

## Changes

A change to an object with a count above 1 copies the object first (`Value::data_mut`). So no other value sees the change, and data cannot form a cycle.

## Limits

- A type that is `int` cannot be told from an integral `num` at run time. A trait that has different implementations for both cannot be called through a trait value; the compiler must reject that program.
- Success and failure of a nested fallible value, `(T ! E) ! F`, cannot be told apart; the compiler must reject that type.
