# leytax

A parser for programming languages with a nice but familiar syntax.

Handles unary operators, operator precedence, compound operators (eg `>=>` fish), multiline comments, structuring parens, and keyword match rules.

Leytax languages will generally make commas and semicolons unnecessary in most situations, but for those situations where a separator is needed, commas can serve both roles.

It is *not* whitespace sensitive. We want to [build](https://github.com/makoConstruct/language) a variation of leytax ("sylphtax") that has all of the above plus sensitivity to line breaks and indentation, but it's looking like it's going to be a really danged complex, and we anticipate that some people wont like it, partly due to that complexity, so leytax is being released separately first. If you want sylphtax, you can start building with leytax. If your language is reasonable and you keep to formatting, a leytax program will compile with no modifications under a sylphtax parser.

Vibecoded, Opus 5, and I haven't reviewed it or used it yet, but it has plenty of tests, and no unsafe, so as long as it performs well, there probably isn't really anything wrong with it!

A Leytax syntax will usually be like this:

```
let a: bool = true
if a {
	print("a was true")
}

if a & !a { print("something") }
# so nothing prints

let adder = fn a:Int b:Int to a + b

#{
	prints 3, probably
	we can't be completely sure, since this isn't actually a programming language
	it's just a syntax, right now.
}
if !!a {
	print(adder(1 2))
} else {
	print(to:error "what?")
}

struct Person {
	name: Text
	birthDate: DateTime
}

struct Point[N:Number] {x:N y:N}
```

**Everything below this line was written by Opus5**

## The shape of it

Two phases.

**Scanning** turns text into a tree of *items*: atoms, operators, strings, comments, commas, and groups (`()`, `[]`, `{}`). Groups nest, but their contents are left completely unparsed. Nothing here depends on the operator table or on the rules.

**Enforestation** turns an item list into nodes, one group at a time, on demand. It is a Pratt loop, and **match rules are dispatched from inside it** — a rule fires at operand position, before the item is treated as an operand, and calls recursively back into the loop for each of its captures.

That interleaving is the whole design. A rule is a frame on the Pratt call stack, which is how

```
2 * if false 4 else 2 * 9
```

groups as `2 * (if false 4 else (2 * 9))` with nothing needing to be regrouped afterwards. A post-pass can't do this: by the time you have a folded tree, `2 * if` has already become `operator('*' '2' 'if')`.

Groups are enforested only when nothing claims them, so a rule whose pattern contains a literal `{` destructures that group's items directly, while a rule that captures it with a plain `$x` enforests it and therefore hits whatever rule is keyed on `{`. Write `{ $e* } -> Block` once and `if`, `elif`, `else` and `for` never need to mention braces.

## A series is a sequence

Juxtaposition does not combine. `address: IrohAddress 2 * 9` is *two* elements, `address: IrohAddress` and `2 * 9`, because an operator only ever reaches its immediate neighbours.

This is load-bearing. It means a singular capture is exactly one series element, bounded for free by the next juxtaposed value — which is why `if $c $t else $e` needs no lookahead, no delimiters, and no fragment specifiers in order to know where `$c` ends.

## Commas

A comma is not an operator and does not appear in the output. It is a hard interrupter: it ends the current expression, the current capture, and the current rule match, and then vanishes.

```
f(a -b)     one argument,  operator('-' 'a' 'b')
f(a, -b)    two arguments, 'a' and unary('-' 'b')
```

That is the whole job. `f(a b)` and `f(a, b)` mean the same thing; the comma exists so you can say which of the two readings above you meant, and to stop a rule reaching across it.

Semicolons are not special. They are ordinary operator characters, available to any language that wants them.

## Operators

The table is closed. A run of operator characters is split greedily into the longest *registered* operators, and anything that can't be matched is an error. Compound operators like `>=>` work because you registered them, not because they were synthesised — a typo'd operator is a diagnostic, never a confident wrong answer.

One consequence worth knowing: if the table registers `<-`, then `a<-b` and `a < -b` differ. This is the only place where whitespace changes a parse, and it is unavoidable in any language with compound operators.

An operator may be infix, prefix, or both. An operator at operand position is prefix; anywhere else it is infix. A prefix-only operator in infix position ends the expression, which is what makes `@a @b` two series elements rather than one.

## Match rules

A rule is a pattern plus an id. Rules are **data**; the client supplies one handler whose body is a `match` on the id. There is no dynamic dispatch and no per-rule allocation anywhere in the parser.

Rules are keyed on their first element, and tried in table order:

- `Rule::prefix(id, "if $c $t else $e")` — keyed on the atom `if`, fires at operand position.
- `Rule::prefix(id, "( $e* )")` — keyed on a `(` group at operand position.
- `Rule::postfix(id, "( $a* )")` — keyed on a `(` group that has an expression to its left. Capture 0 is that expression.

Pattern elements:

| | |
|---|---|
| `if` | a literal atom |
| `=` | a literal operator |
| `$x` | one series element |
| `$x*` | a sequence of elements, up to the end of the scope or the next literal; commas between them are ignored |
| `{` `}` | destructure a group of that kind |
| `@eos` | end of scope: the end of the enclosing group, or a comma |
| `!` | cut — past this point, failure is reported rather than falling through to the next rule |

### How much a capture takes

- **followed by another capture, or by a literal atom** — bounded by juxtaposition. This is the `if $c $t else $e` case, and it is why adjacent captures are determinate here even though `macro_rules!` has to reject the analogous thing.
- **followed by a literal operator** — parsed at that operator's left binding power, which is exactly the condition that makes the loop stop before it. So `let $n : $t = $v` needs no annotations.
- **trailing** — greedy over operators, still exactly one element. `else b, d` is `else b` then `d`, because a comma interrupts. `else b d` is `(if … else b)` then `d`, because juxtaposition ends it.

A sequence capture runs to the end of its scope, or to the literal that follows it, so `fn $a* to $b` collects parameters until it sees `to`. Two adjacent sequence captures (`$a* $b*`) are genuinely ambiguous, and are rejected when the table is built.

A capture will not consume an atom that appears as a literal later in the same pattern, so `else` behaves as a reserved word inside the `if` rule and nowhere else.

### Error rules

Put them at the bottom of each keyword's ladder:

```rust
Rule::prefix(2, "if $c @eos")   // "'if' has no body"
Rule::prefix(3, "if")           // "stray 'if'"
```

The `@eos` anchor stops a partial rule from stealing a match mid-stream. The final bare rule has to be unanchored or it never fires — **and that bare rule is what reserves the keyword.** If you leave a ladder open-ended, every rule keyed on that atom can fail and the atom degrades to a plain atom, so `struct = 3` becomes an assignment to a variable named `struct`. That is a per-keyword decision and it is invisible unless you go looking for it.

### Choosing which brackets are invocable

`if p.x < 0 { … }` only works because the invocation rule claims `(` and not `{`. Nothing in the parser knows this; it is a property of your rule table. A language that adds `$h { $a* }` for struct literals reintroduces the ambiguity Rust solved by banning struct literals in `if` scrutinees.

Likewise `if (a) (b)` parses the condition as a call and then reports *"'if' has no body"*, which is true and completely misleading. A language wanting C-style parenthesised conditions should write the parens into the pattern (`if ( $c ) $t`) rather than hoping.

## Building your own tree

`parse` is generic over a `Builder`. You supply constructors for the primitives and one handler for your rules, and you get your own AST out — the parser never sees it.

```rust
pub trait Builder {
	type Node;
	fn atom(&mut self, s: &str, span: Span) -> Result<Self::Node, LeyError>;
	fn str(&mut self, kind: char, v: &str, span: Span) -> Result<Self::Node, LeyError>;
	fn comment(&mut self, v: &str, span: Span) -> Result<Self::Node, LeyError>;
	fn unary(&mut self, op: &str, v: Self::Node, span: Span) -> Result<Self::Node, LeyError>;
	fn operator(&mut self, op: &str, l: Self::Node, r: Self::Node, span: Span) -> Result<Self::Node, LeyError>;
	fn paren(&mut self, kind: char, contents: Vec<Self::Node>, span: Span) -> Result<Self::Node, LeyError>;
	fn series(&mut self, contents: Vec<Self::Node>, span: Span) -> Result<Self::Node, LeyError>;
	fn rule(&mut self, id: u16, caps: Caps<Self::Node>, span: Span) -> Result<Self::Node, LeyError>;
}
```

`LeyAst` is the built-in builder, for when you just want the reader tree:

```rust
pub struct Span {pub from: usize, pub to: usize}
pub struct LeyAst {pub v: LeyAstVar, pub span: Span}

pub enum LeyAstVar {
	Series(Vec<Box<LeyAst>>),
	Atom(String),
	Str{ kind: char, v: String },
	Unary{ op: String, v: Box<LeyAst> },
	Operator{ op: String, l: Box<LeyAst>, r: Box<LeyAst> },
	Comment(String),
	Paren{ kind: char, contents: Vec<Box<LeyAst>> },
}
```

There is no `head` field. Invocation is a rule, not a parser feature.

## Not done yet

- **Progress-based diagnostics.** When several rules in a ladder fail, the one that got furthest should own the error message. `if a b, else c` currently reports *"'else' without 'if'"* when the real complaint is *"expected `else`, found `,`"*. See `syntax-parse`.
- **Prefix-shared ladders.** All the `if` rules share `if $c`, and it is currently re-enforested once per rule tried. Compiling a ladder into a trie fixes that, and makes progress tracking fall out of it.
- **Error nodes should retain their captures**, so tooling can still see the subtree that was parsed before the complaint.
