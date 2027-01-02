# Grammar

The formal syntax of the language described in [language.md](language.md). All rules here are CHOSEN unless language.md marks them otherwise. The parser is in `compiler/src/parser/`.

Notation: `'x'` is a token, `[x]` is optional, `{x}` is zero or more, `|` is a choice, `list(x)` is `[ x { ',' x } [ ',' ] ]`.

## What it must do

- [x] Every file in `examples/` parses.
- [x] Each rule in [Restrictions](#restrictions) has a diagnostic with a fix.

### Tokens

```ebnf
IDENT    = ( letter | '_' ) { letter | digit | '_' } ;      (* ASCII; '_' alone is the hole *)
INT      = digit { digit | '_' } | '0x' hex { hex | '_' } | '0o' octal { octal | '_' } | '0b' bit { bit | '_' }
         | "b'" ( ascii | byte_escape | "\'" ) "'" ;            (* the number of one byte: b'a', b'\n', b'\xff' *)
NUM      = digits '.' digits [ exp ] | digits exp ;          (* exact: 0.1, 1e3 *)
FLOAT    = ( digits | NUM ) 'f' ;                            (* 0.5f, 2f *)
STR      = '"' { char | escape | '{{' | '}}' | '{' expr '}' } '"' ;
RAWSTR   = 'r"' { char } '"' | 'r#"' { char } '"#' | 'r##"' { char } '"##' | ... ;
BYTES    = 'b"' { char | escape } '"' ;                     (* UTF-8, no interpolation *)
escape   = byte_escape | '\u{' hex { hex } '}' ;
byte_escape = '\n' | '\r' | '\t' | '\0' | '\\' | '\"' | '\x' hex hex ;
comment  = '//' to end of line ;                             (* '///' documents the next item *)
```

A `.` belongs to a number only when a digit immediately follows it, so `1.max(2)` and `0..10` need no spaces. Spaces or line comments can separate the dot from a method name. For example, `3. abs()` calls a method, but `let x = 3.;` gives E0002 and suggests `3.0`.

In a `STR`, each run of text between interpolations must decode to valid UTF-8. For example, `"\xc3\xa9"` gives `"é"`, but `"\xff"` gives E0004. `BYTES` has no such restriction.

Inside an interpolation, only brace tokens count toward the nesting depth. For example, `"{b'{'}"` gives `"123"`. A brace inside a byte literal, byte string or raw string belongs to that literal.

Keywords: `break const continue else enum false fn for if impl in let loop match mut pub pure return self Self struct trait true type use while`. The words `test`, `requires`, `ensures` and `uses` are keywords only in their positions below.

### Items

Spaces and line comments can surround `::`, including before a group of imports. The two colons must stay together.

```ebnf
module   = { use } { item } ;
use      = 'use' path [ '::' '{' list(IDENT) '}' ] ';' ;     (* absolute; no wildcard, no rename *)
path     = IDENT { '::' IDENT } ;

item     = { attr } ( [ 'pub' ] ( fn | struct | enum | trait | const | alias ) | impl | test ) ;
attr     = '#[' path [ '{' list(field_init) '}' ] ']' ;

fn       = [ 'pure' ] 'fn' IDENT [ generics ] '(' list(param) ')' [ '->' type ]
           { 'requires' head_expr | 'ensures' head_expr } ( block | ';' ) ;
param    = [ 'mut' ] 'self' | [ 'mut' ] IDENT ':' type [ '=' expr ] ;
generics = '<' list( IDENT [ ':' bounds ] ) '>' ;
bounds   = path_type { '&' path_type } ;

struct   = 'struct' IDENT [ generics ] [ ':' bounds ] '{' list(field) { method } '}' ;
field    = { attr } [ 'pub' ] IDENT ':' type [ '=' expr ] ;
enum     = 'enum' IDENT [ generics ] [ ':' bounds ] '{' list(variant) { method } '}' ;
variant  = { attr } IDENT [ '(' list(type) ')' | '{' list(field) '}' ] ;
trait    = 'trait' IDENT [ generics ] [ ':' bounds ] '{' { method } '}' ;
method   = { attr } [ 'pub' ] fn ;
impl     = 'impl' [ generics ] path_type 'for' type '{' { method } '}' ;     (* only for a type of `std` *)

const    = 'const' IDENT ':' type '=' expr ';' ;
alias    = 'type' IDENT [ generics ] '=' plain [ '!' plain ] { '|' plain } ';' ;
test     = 'test' TEST_NAME [ 'uses' IDENT { ',' IDENT } ] block ;
```

The parser accepts `;` in place of a function body. Only trait methods and native declarations in `std` can omit the body. Otherwise `check` reports E0135.

`TEST_NAME` has the same opening and closing quotes as a `STR` token. The test runner uses the source text between them as written. It does not check or decode escapes or evaluate expressions. For example, `test "a\nb"` has a backslash and an `n` in its name.

### Types

```ebnf
type      = plain [ '!' plain { '|' plain } ] ;               (* User ! HttpError | DecodeError *)
plain     = bounds | '(' list(type) ')' | 'fn' '(' list(type) ')' [ '->' type ] ;
path_type = ( path | 'Self' ) [ '<' list(type) '>' ] ;
```

A function type takes the full result after `->`. In `type F = fn() -> int ! A | B;`, `F` is a function that returns `int ! A | B`. To put the errors on the function value instead, write `(fn() -> int) ! A | B`.

The parser reads type arguments on `Self`, but `check` rejects them with E0301. `(T)` is grouping, `(T, U)` is a tuple, and `()` is the unit type. `A & B` is a value that implements both traits.

### Statements and expressions

```ebnf
block    = '{' { stmt } [ expr ] '}' ;
stmt     = 'let' [ 'mut' ] pattern [ ':' type ] '=' expr [ 'else' block ] ';'
         | 'let' 'mut' IDENT ';'
         | place assign_op expr ';'
         | expr ';' | block_expr ;
assign_op = '=' | '+=' | '-=' | '*=' | '/=' | '%=' ;
place    = ( IDENT | 'self' ) { '.' IDENT | '.' INT | '[' expr ']' } ;

expr     = closure | 'return' [ expr ] | 'break' [ expr ] | 'continue' | pipe ;
closure  = ( binding | '(' list( binding [ ':' type ] ) ')' ) '=>' expr ;
binding  = IDENT | '_' | '(' list(pattern) ')' ;
pipe     = range { '|>' postfix } ;
range    = or | [ or ] ( '..' [ or ] | '..=' or ) ;
or       = and { '||' and } ;
and      = cmp { '&&' cmp } ;
cmp      = sum [ ( '==' | '!=' | '<' | '<=' | '>' | '>=' ) sum ] ;
sum      = product { ( '+' | '-' ) product } ;
product  = unary { ( '*' | '/' | '%' ) unary } ;
unary    = { '-' | '!' } postfix ;
postfix  = primary { '?' | '.' IDENT [ [ turbofish ] args ] | '.' INT | args | '[' expr ']' } ;
args     = '(' list( [ IDENT ':' ] [ 'mut' ] expr ) ')' ;
turbofish = '::' '<' list(type) '>' ;

primary  = literal | '_' | path_expr | record | block_expr
         | '(' list(expr) ')' | '[' list(expr) ']'
         | '[' ':' ']' | '[' expr ':' expr { ',' expr ':' expr } [ ',' ] ']' ;
path_expr = ( path | 'self' | 'Self' { '::' IDENT } ) [ turbofish ] ;
record   = ( path | 'Self' { '::' IDENT } ) '{' [ '...' expr [ ',' ] ] list(field_init) '}' ;
field_init = IDENT [ ':' expr ] ;                            (* 'name' means 'name: name' *)

block_expr = block | if | match | loop | while | for ;
if       = 'if' cond block [ 'else' ( if | block ) ] ;
cond     = head_expr | part { '&&' part } ;
part     = head_expr | 'let' pattern '=' [ 'mut' ] head_expr ;          (* '&&' ends it; '||' needs parentheses *)
match    = 'match' [ 'mut' ] head_expr '{' { pattern [ 'if' head_expr ] '=>' ( expr ',' | block_expr [ ',' ] ) } '}' ;
loop     = 'loop' block ;
while    = 'while' cond block ;
for      = 'for' pattern 'in' head_expr block ;
```

After a member dot, an integer does not consume the next dot. Thus `pair.0.1` has two tuple indices, as does `pair.0 . 1`. The type checker requires each index to contain only decimal digits. Formatting keeps `1 .0` distinct from the decimal `1.0`.

`head_expr` is `expr` without a record literal or closure at its top level. Parentheses allow both. The comma after the last `match` arm is optional. A statement or arm that starts with a `block_expr` ends at its `}` unless `.` or `?` follows. A bare `{ ... }` directly after `=>` always ends the body, even before `.` or `?`. An arm that ends with such a block expression needs no comma. Thus `if ready {} [a, b]` starts a list after the `if`. Use parentheses to index the result: `(if ready { a } else { b })[i]`.

### Patterns

```ebnf
pattern  = single { '|' single } ;
single   = '_' | literal | '-' ( INT | NUM | FLOAT ) | end '..=' end
         | IDENT [ ':' type ]                                (* Err(e: HttpError), or a constant *)
         | '_' ':' type                                      (* Err(_: HttpError) *)
         | path [ '(' list(pattern) ')' | '{' list( IDENT [ ':' pattern ] ) [ '..' ] '}' ]
         | '(' list(pattern) ')' ;
end      = [ '-' ] INT | path ;                              (* the path of an int constant *)
```

An `IDENT` that names a variant without fields in scope is a compile error with the qualified form as its fix; it never becomes a new binding. The name of a constant stands for its value, which must be a literal or a number literal after `-` (E0436); so the compiler still knows which values an arm covers. A range takes such constants too, as in `FIRST..=LAST`, and one that starts after its end is E0121. Any other name that starts with a capital letter is E0436 too: a typing error would otherwise match everything. `None`, `Some`, `Ok` and `Err` are always in scope.

## Restrictions

- [x] CHOSEN: a block is the whole body of a closure, as in a match arm. `() => { a }.f()` is an error, because a reader cannot see what `.f()` belongs to. `({ a }.f())` is correct.
- [x] `_` as an expression occurs exactly once in each pipe step, and never outside one. It cannot be inside a closure in the step.
- [x] Comparisons do not chain: `a < b < c` is an error.
- [x] There is no `as`, `&x`, `*x`, lifetime, `dyn`, `async`, `unsafe`, `macro!()` or `mod`. Each gives a diagnostic that names the replacement.
- [x] `x += 1` is a statement, not an expression.
- [x] A `let ... else` block must leave the enclosing block.
- [x] In an interpolation, a `"` starts a nested string.
- [x] A string ends on its line. Only a raw string, `r"..."` or `r#"..."#`, can have several lines. It has any number of `#`, the same on both sides. A word directly after its end is an error that names the form with one more `#`. Code in a normal string, such as `"a { margin: 0 }"`, is one error with the fix to insert `r`. Bytes have no raw form: `br"..."` is one error (E0003) with the fix `r"...".to_bytes()`.

## How it works

- `compiler/src/parser.rs`

## Implementation inventory

- `compiler/src/lexer.rs`: tokens
- `compiler/src/parser.rs`, `compiler/src/parser/`: the parser
- `compiler/src/ast.rs`: the syntax tree

## Tests asserting this spec

- `compiler/src/lexer.rs` (test module)
- `compiler/src/parser/tests.rs`

## Known gaps (current cycle)

None known.

## Out of scope

- Block comments: line comments are enough, and one form keeps the formatter simple.
- A `char` type: `chars()` gives one-character `str` values, because the user asked for no zoo of string types.
