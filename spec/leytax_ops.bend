import Base

# haven't read this, should probably regenerate it later on, probably in a nicer formal language than bend

# A first slice of leytax: atoms, infix operators from a precedence table, and
# round parens. Built the same way as spec/sexp.bend:
#
#   tree --flatten--> tokens --spell (with chosen whitespace)--> text
#
# The new part is precedence. Leaving parens out of the text loses
# information, since `a + b * c` has the tokens of both (a + b) * c and
# a + (b * c). So the spec needs a third ingredient: a rule saying which tree
# a string of tokens stands for when no parens say otherwise. That rule is
# `fits`, below.
#
# Not covered yet: prefix operators, juxtaposition (series), [] and {},
# strings, comments, commas, match rules, greedy splitting of operator runs,
# and unicode identifiers.

# ---------------------------------------------------------------------------
# Trees
# ---------------------------------------------------------------------------

# `(a + b) * c` is Infix{"*", Paren{Infix{"+", Atom{"a"}, Atom{"b"}}}, Atom{"c"}}.
# Parens stay in the tree, as they do in leytax's output.
type Expr is Data:
  Atom{name: String}
  Infix{op: String, l: Expr, r: Expr}
  Paren{inner: Expr}

# ---------------------------------------------------------------------------
# The operator table
# ---------------------------------------------------------------------------

# Binding powers as in src/lib.rs: `Bp::of(level, Left)` is (2*level+1,
# 2*level+2) and `Bp::of(level, Right)` is (2*level+2, 2*level+1).
type OpDef is Data:
  OpDef{name: String, left: Nat, right: Nat}

# If an operator appears twice, the first entry counts.
def known(tbl: List<&2, OpDef>, +op: String) -> Bool:
  match tbl:
    case Nil{}:
      False{}
    case Con{d, rest}:
      match d:
        case OpDef{name, l, r}:
          Bool.or(String.eq(name, op), known(rest, op))

def left_bp(tbl: List<&2, OpDef>, +op: String) -> Nat:
  match tbl:
    case Nil{}:
      0n
    case Con{d, rest}:
      match d:
        case OpDef{name, l, r}:
          Bool.pick(Nat, String.eq(name, op), l, left_bp(rest, op))

def right_bp(tbl: List<&2, OpDef>, +op: String) -> Nat:
  match tbl:
    case Nil{}:
      0n
    case Con{d, rest}:
      match d:
        case OpDef{name, l, r}:
          Bool.pick(Nat, String.eq(name, op), r, right_bp(rest, op))

# ---------------------------------------------------------------------------
# Precedence
# ---------------------------------------------------------------------------
#
# `fits(tbl, e, lo, hi)` says that e can be written without parens around it
# between an operator to its left whose right binding power is `lo`, and an
# operator to its right whose left binding power is `hi`. Use 0n for "no
# operator there". Explicit Parens reset the context to (0n, 0n).
#
# For an operator node to sit where it is:
# - it must bind its left operand tighter than the operator to its left does,
#   or the operator to its left would have taken that operand: left > lo;
# - the operator to its right must not bind tighter than this one, or it would
#   have taken the right operand: not (hi > right).
#
# Its operands inherit the outer context on their outer side, and this
# operator on their inner side. This is the Pratt parser's behaviour written as
# a property of the result, rather than as a loop that produces it.
#
# A first attempt that only compared each operator with its immediate
# children looks equivalent, but is wrong when one precedence level mixes
# left and right associative operators. Passing lo and hi down handles that.
def fits(+tbl: List<&2, OpDef>, e: Expr, +lo: Nat, +hi: Nat) -> Bool:
  match e:
    case Atom{a}:
      True{}
    case Paren{x}:
      fits(tbl, x, 0n, 0n)
    case Infix{+op, l, r}:
      Bool.and(
        Bool.and(known(tbl, op),
          Bool.and(Nat.is_gt(left_bp(tbl, op), lo), Bool.not(Nat.is_gt(hi, right_bp(tbl, op))))),
        Bool.and(fits(tbl, l, lo, left_bp(tbl, op)), fits(tbl, r, right_bp(tbl, op), hi)))

# ---------------------------------------------------------------------------
# Tokens
# ---------------------------------------------------------------------------

type Token is Data:
  LParen{}
  RParen{}
  Word{text: String}
  Oper{text: String}

def append(xs: List<&2, Token>, ys: List<&2, Token>) -> List<&2, Token>:
  List.append(&2, Token, xs, ys)

def flatten(e: Expr) -> List<&2, Token>:
  match e:
    case Atom{a}:
      [Word{a}]
    case Paren{x}:
      LParen{} <> append(flatten(x), [RParen{}])
    case Infix{op, l, r}:
      append(flatten(l), Oper{op} <> flatten(r))

# ---------------------------------------------------------------------------
# Text
# ---------------------------------------------------------------------------

type Piece is Data:
  Gap{ws: String}
  Tok{tok: Token}

def Token.spell(t: Token) -> String:
  match t:
    case LParen{}:
      "("
    case RParen{}:
      ")"
    case Word{s}:
      s
    case Oper{s}:
      s

def spell(ps: List<&2, Piece>) -> String:
  match ps:
    case Nil{}:
      ""
    case Con{p, rest}:
      match p:
        case Gap{ws}:
          ws ++ spell(rest)
        case Tok{t}:
          Token.spell(t) ++ spell(rest)

def tokens_of(ps: List<&2, Piece>) -> List<&2, Token>:
  match ps:
    case Nil{}:
      Nil{}
    case Con{p, rest}:
      match p:
        case Gap{ws}:
          tokens_of(rest)
        case Tok{t}:
          t <> tokens_of(rest)

# ---------------------------------------------------------------------------
# Which spellings are allowed
# ---------------------------------------------------------------------------

def nonempty(s: String) -> Bool:
  match s:
    case SNil{}:
      False{}
    case SCon{c, rest}:
      True{}

def all_space(s: String) -> Bool:
  match s:
    case SNil{}:
      True{}
    case SCon{c, rest}:
      Bool.and(Char.is_space(c), all_space(rest))

# ASCII letters, digits and `_`. (leytax accepts any unicode alphanumeric.)
def is_word_char(+c: Char) -> Bool:
  match c:
    case Chr{+x}:
      Bool.or(Char.is_alpha(Chr{x}), Bool.or(Char.is_digit(Chr{x}), U32.is_eq(x, 95)))

def all_word_chars(s: String) -> Bool:
  match s:
    case SNil{}:
      True{}
    case SCon{+c, rest}:
      Bool.and(is_word_char(c), all_word_chars(rest))

# DEFAULT_OPERATOR_CHARS in src/lib.rs: ! $ % & * + - . / : ; < = > ? @ \ ^ | ~
def is_op_char(c: Char) -> Bool:
  String.contains("!$%&*+-./:;<=>?@\\^|~", Char.show(c))

def all_op_chars(s: String) -> Bool:
  match s:
    case SNil{}:
      True{}
    case SCon{c, rest}:
      Bool.and(is_op_char(c), all_op_chars(rest))

def Piece.ok(+tbl: List<&2, OpDef>, p: Piece) -> Bool:
  match p:
    case Gap{+ws}:
      Bool.and(nonempty(ws), all_space(ws))
    case Tok{t}:
      match t:
        case LParen{}:
          True{}
        case RParen{}:
          True{}
        case Word{+s}:
          Bool.and(nonempty(s), all_word_chars(s))
        case Oper{+s}:
          Bool.and(nonempty(s), Bool.and(all_op_chars(s), known(tbl, s)))

# 0n: not a word or operator, 1n: a word, 2n: an operator.
def kind(p: Piece) -> Nat:
  match p:
    case Gap{ws}:
      0n
    case Tok{t}:
      match t:
        case LParen{}:
          0n
        case RParen{}:
          0n
        case Word{s}:
          1n
        case Oper{s}:
          2n

# Two words in a row need a gap, and so do two operators in a row.
# `prev` is the kind of the piece before `ps`.
def separated(ps: List<&2, Piece>, +prev: Nat) -> Bool:
  match ps:
    case Nil{}:
      True{}
    case Con{+p, rest}:
      Bool.and(
        Bool.or(Nat.is_eq(prev, 0n), Bool.not(Nat.is_eq(prev, kind(p)))),
        separated(rest, kind(p)))

def all_ok(+tbl: List<&2, OpDef>, ps: List<&2, Piece>) -> Bool:
  match ps:
    case Nil{}:
      True{}
    case Con{p, rest}:
      Bool.and(Piece.ok(tbl, p), all_ok(tbl, rest))

def valid(+tbl: List<&2, OpDef>, +ps: List<&2, Piece>) -> Bool:
  Bool.and(all_ok(tbl, ps), separated(ps, 0n))

# ---------------------------------------------------------------------------
# A table for examples
# ---------------------------------------------------------------------------

# A piece of OperatorTable::default(): `=` at level 1 right, `+ -` at 6 left,
# `*` at 7 left.
def example_table() -> List<&2, OpDef>:
  [OpDef{"=", 4n, 3n}, OpDef{"+", 13n, 14n}, OpDef{"-", 13n, 14n}, OpDef{"*", 15n, 16n}]
