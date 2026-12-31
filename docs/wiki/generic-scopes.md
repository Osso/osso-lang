# Generic scope lookup

The [language spec](../specs/language.md#types-and-traits) defines when a type parameter name is a duplicate.

`GenericScope` in `compiler/src/signature.rs` stores a list of names in declaration order and a hash map from each name to its first index. The list keeps a slot for every declaration, even a duplicate, so a duplicate does not change the indices of later parameters. The checker uses the list to display parameter names and the map to look up names without scanning the list.

A method sees the enclosing parameters first. If it declares no type parameters, signature collection and body checking borrow the enclosing scope, and body checking also borrows the enclosing bounds. Otherwise, both stages copy the scope and append the method parameters. Body checking also copies the enclosing bounds and appends the method bounds. For an unqualified type name, lookup checks the generic scope before `Self` and module names. A generic match gives `Type::Param` with the first index, or the corresponding type argument inside an alias expansion.

For a call or reference such as `Box::make`, the checker visits the parameter types, result type and arguments of method bounds once. Each `Type::Param` that names an enclosing parameter marks its slot. Method parameters have later indices, outside these slots. The checker unifies each unmarked argument with `()`.

Signature collection checks only the parameters introduced by the current declaration. It compares each parameter's index with the first index for its name and reports E0203 at the new name if the indices differ. An inherited duplicate adds a slot but does not change the first index for that name or produce another E0203 in a method. A method parameter that reuses an enclosing name produces its own E0203.
