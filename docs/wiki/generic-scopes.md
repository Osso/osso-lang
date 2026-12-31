# Generic scope lookup

The [language spec](../specs/language.md#types-and-traits) defines when a type parameter name is a duplicate.

`GenericScope` in `compiler/src/signature.rs` stores a list of names in declaration order and a hash map from each name to its first index. The list keeps a slot for every declaration, even a duplicate, so a duplicate does not change the indices of later parameters. The checker uses the list to display parameter names and the map to look up names without scanning the list.

A method sees the enclosing parameters first. If it declares no type parameters, signature collection and body checking borrow the enclosing scope. The checker also borrows the enclosing bounds. Otherwise it copies the scope and appends the method parameters. For an unqualified type name, lookup checks the generic scope before `Self` and module names. A generic match gives `Type::Param` with the first index, or the corresponding type argument inside an alias expansion.

Signature collection checks only the parameters introduced by the current declaration. It compares each parameter's index with the first index for its name and reports E0203 at the new name if the indices differ. An inherited duplicate can affect lookup, but it does not produce another diagnostic in a method. A new method parameter with the same name fails its own check.
