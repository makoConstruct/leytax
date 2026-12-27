//! Generated from `parser_tests.rs`: the same suite, run against `leytree::compact`.
//!
//! The reader layer on its own (`LeyAst`, no rules), and then a small language built with a
//! custom `Builder` and the rule ladders from the readme.

use leytree::compact::*;

// ---------------------------------------------------------------------------
// The reader layer
// ---------------------------------------------------------------------------

fn show(src: &str) -> String {
    match parse_default(src) {
        Ok(ast) => ast.show(),
        Err(errors) => panic!(
            "unexpected errors:\n{}",
            errors
                .iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}

#[test]
fn juxtaposition_does_not_combine() {
    assert_eq!(show("a b c"), "series('a' 'b' 'c')");
    assert_eq!(show("a + b c"), "series(operator('+' 'a' 'b') 'c')");
    assert_eq!(show("address: IrohAddress 2 * 9"), {
        "series(operator(':' 'address' 'IrohAddress') operator('*' '2' '9'))"
    });
}

#[test]
fn precedence_and_associativity() {
    assert_eq!(
        show("a + b * c"),
        "series(operator('+' 'a' operator('*' 'b' 'c')))"
    );
    assert_eq!(
        show("a * b + c"),
        "series(operator('+' operator('*' 'a' 'b') 'c'))"
    );
    assert_eq!(
        show("a - b - c"),
        "series(operator('-' operator('-' 'a' 'b') 'c'))"
    );
    assert_eq!(
        show("a = b = c"),
        "series(operator('=' 'a' operator('=' 'b' 'c')))"
    );
}

#[test]
fn prefix_operators() {
    assert_eq!(show("-a"), "series(unary('-' 'a'))");
    assert_eq!(show("a - -b"), "series(operator('-' 'a' unary('-' 'b')))");
    // `@` is prefix-only, so it can never take the thing on its left.
    assert_eq!(show("@a @b"), "series(unary('@' 'a') unary('@' 'b'))");
}

#[test]
fn there_are_no_heads() {
    // Invocation is a rule. With no rules, a paren is just a paren.
    assert_eq!(show("f(a)"), "series('f' paren('(' ['a']))");
    assert_eq!(show("Mailbox[T]"), "series('Mailbox' paren('[' ['T']))");
}

#[test]
fn commas_interrupt_then_vanish() {
    // The whole reason commas exist: choosing between infix and prefix.
    assert_eq!(show("a -b"), "series(operator('-' 'a' 'b'))");
    assert_eq!(show("a, -b"), "series('a' unary('-' 'b'))");
    // They leave nothing behind.
    assert_eq!(show("a, b"), "series('a' 'b')");
    assert_eq!(show("a b"), "series('a' 'b')");
}

#[test]
fn semicolons_are_ordinary_operator_fodder() {
    // Not an interrupter, and not in the default table — a language that wants one registers it.
    let e = parse_default("a; b").unwrap_err();
    assert!(
        e[0].message.contains("not a registered operator"),
        "{}",
        e[0].message
    );

    let cfg = Config {
        operators: OperatorTable::default().infix(0, Assoc::Left, &[";"]),
        rules: Vec::new(),
    };
    let ast = parse("a; b", &cfg, &mut LeyAstBuilder).unwrap();
    assert_eq!(ast.show(), "series(operator(';' 'a' 'b'))");
}

#[test]
fn the_operator_table_is_closed() {
    // A run splits into the longest registered operators, so spacing can't change the parse.
    assert_eq!(show("a =-b"), "series(operator('=' 'a' unary('-' 'b')))");
    assert_eq!(show("a = -b"), "series(operator('=' 'a' unary('-' 'b')))");
    assert_eq!(show("a<=b"), "series(operator('<=' 'a' 'b'))");

    // An unregistered operator is a diagnostic, not a silently invented one.
    let e = parse_default("a ~ b").unwrap_err();
    assert!(
        e[0].message.contains("not a registered operator"),
        "{}",
        e[0].message
    );
}

#[test]
fn comments() {
    assert_eq!(show("# hi\na"), "series(comment('hi') 'a')");
    assert_eq!(
        show("#( a #( b ) c )d"),
        "series(comment(' a #( b ) c ') 'd')"
    );
    // Comments never act as operands, so `@` still finds nothing to its left.
    assert_eq!(
        show("b\n# why\n@a"),
        "series('b' comment('why') unary('@' 'a'))"
    );
}

#[test]
fn strings() {
    assert_eq!(show(r#""ab""#), r#"series(str('ab' '"'))"#);
    assert_eq!(show("`ab`"), "series(str('ab' '`'))");
    assert_eq!(show(r#""a\nb\"c""#), r#"series(str('a\nb"c' '"'))"#);
    // One newline right after the opening quote is dropped.
    assert_eq!(show("\"\n  anyboo\n\""), r#"series(str('  anyboo\n' '"'))"#);
}

#[test]
fn numbers_keep_their_decimal_point() {
    assert_eq!(show("2.5"), "series('2.5')");
    assert_eq!(show("a.b"), "series(operator('.' 'a' 'b'))");
}

#[test]
fn reader_errors() {
    for (src, want) in [
        ("(a", "never closed"),
        ("[a)", "doesn't close"),
        ("a)", "closes nothing"),
        ("\"a", "unterminated"),
        ("a +", "missing its right operand"),
        ("a / / b", "not a prefix operator"),
    ] {
        let e = parse_default(src).unwrap_err();
        assert!(
            e.iter().any(|e| e.message.contains(want)),
            "{src:?} gave {e:?}"
        );
    }
}

#[test]
fn spans() {
    let ast = parse_default("ab + c").unwrap();
    let LeyAstVar::Series(items) = &ast.v else {
        panic!()
    };
    assert_eq!(items[0].span, Span::new(0, 6));
    let LeyAstVar::Operator { l, r, .. } = &items[0].v else {
        panic!()
    };
    assert_eq!(l.span, Span::new(0, 2));
    assert_eq!(r.span, Span::new(5, 6));
}

// ---------------------------------------------------------------------------
// A small language, built with its own tree
// ---------------------------------------------------------------------------

const IF: u16 = 0;
const IF1: u16 = 1;
const IF_NO_BODY: u16 = 2;
const STRAY_IF: u16 = 3;
const ELSE_NO_IF: u16 = 4;
const STRAY_ELSE: u16 = 5;
const STRUCT: u16 = 6;
const STRAY_STRUCT: u16 = 7;
const ROUND_BLOCK: u16 = 8;
const CURLY_BLOCK: u16 = 9;
const INVOCATION: u16 = 10;
const LET: u16 = 11;
const FN: u16 = 12;
const INDEX: u16 = 13;
const IN: u16 = 14;
const STRAY_IN: u16 = 15;

fn lang() -> Config {
    Config {
        // `$` is an operator character, but nothing is registered on it by default. Making it a
        // prefix operator is the whole of what `in $a + $b` needs from the operator table; `in`
        // itself is an ordinary keyword rule. Tighter than `.`, so `$a.x` is a field of `$a`.
        operators: OperatorTable::default().prefix(10, &["$"]),
        rules: vec![
            Rule::prefix(IF, "if $c $t else $e"),
            Rule::prefix(IF1, "if $c $t"),
            Rule::prefix(IF_NO_BODY, "if $c @eos"),
            Rule::prefix(STRAY_IF, "if"),
            Rule::prefix(ELSE_NO_IF, "else $x"),
            Rule::prefix(STRAY_ELSE, "else"),
            Rule::prefix(STRUCT, "struct $n { $f* }"),
            Rule::prefix(STRAY_STRUCT, "struct"),
            Rule::prefix(LET, "let $n = $v"),
            Rule::prefix(FN, "fn $a* to $b"),
            Rule::prefix(IN, "in $b"),
            Rule::prefix(STRAY_IN, "in"),
            Rule::prefix(ROUND_BLOCK, "( $e* )"),
            Rule::prefix(CURLY_BLOCK, "{ $e* }"),
            Rule::postfix(INVOCATION, "( $a* )"),
            Rule::postfix(INDEX, "[ $a* ]"),
        ],
    }
}

/// The client's own tree. The parser never sees this type.
#[derive(Debug, Clone)]
enum N {
    Atom(String),
    Str(char, String),
    Comment(String),
    Unary(String, Box<N>),
    Operator(String, Box<N>, Box<N>),
    Paren(char, Vec<N>),
    Series(Vec<N>),
    Named(&'static str, Vec<Arg>),
}

#[derive(Debug, Clone)]
enum Arg {
    One(N),
    Seq(Vec<N>),
}

impl N {
    fn show(&self) -> String {
        fn list(v: &[N]) -> String {
            v.iter().map(|n| n.show()).collect::<Vec<_>>().join(" ")
        }
        match self {
            N::Atom(a) => quoted(a),
            N::Str(k, v) => format!("str({} {})", quoted(v), quoted(&k.to_string())),
            N::Comment(c) => format!("comment({})", quoted(c)),
            N::Unary(op, v) => format!("unary({} {})", quoted(op), v.show()),
            N::Operator(op, l, r) => {
                format!("operator({} {} {})", quoted(op), l.show(), r.show())
            }
            N::Paren(k, v) => format!("paren({} [{}])", quoted(&k.to_string()), list(v)),
            N::Series(v) => format!("series({})", list(v)),
            N::Named(name, args) => {
                let args: Vec<String> = args
                    .iter()
                    .map(|a| match a {
                        Arg::One(n) => n.show(),
                        Arg::Seq(v) => format!("[{}]", list(v)),
                    })
                    .collect();
                format!("{name}({})", args.join(" "))
            }
        }
    }
}

struct Lang;

impl Builder for Lang {
    type Node = N;

    fn atom(&mut self, s: &str, _: Span) -> Result<N, LeyError> {
        Ok(N::Atom(s.to_string()))
    }
    fn str(&mut self, kind: char, v: &str, _: Span) -> Result<N, LeyError> {
        Ok(N::Str(kind, v.to_string()))
    }
    fn comment(&mut self, v: &str, _: Span) -> Result<N, LeyError> {
        Ok(N::Comment(v.to_string()))
    }
    fn unary(&mut self, op: &str, v: N, _: Span) -> Result<N, LeyError> {
        Ok(N::Unary(op.to_string(), Box::new(v)))
    }
    fn operator(&mut self, op: &str, l: N, r: N, _: Span) -> Result<N, LeyError> {
        Ok(N::Operator(op.to_string(), Box::new(l), Box::new(r)))
    }
    fn paren(&mut self, kind: char, contents: Vec<N>, _: Span) -> Result<N, LeyError> {
        Ok(N::Paren(kind, contents))
    }
    fn series(&mut self, contents: Vec<N>, _: Span) -> Result<N, LeyError> {
        Ok(N::Series(contents))
    }

    /// One `match`, no dynamic dispatch.
    fn rule(&mut self, id: u16, mut caps: Caps<N>, span: Span) -> Result<N, LeyError> {
        Ok(match id {
            IF => N::Named(
                "If",
                vec![
                    Arg::One(caps.one(0)),
                    Arg::One(caps.one(1)),
                    Arg::One(caps.one(2)),
                ],
            ),
            IF1 => N::Named("If1", vec![Arg::One(caps.one(0)), Arg::One(caps.one(1))]),
            STRUCT => N::Named("Struct", vec![Arg::One(caps.one(0)), Arg::Seq(caps.seq(1))]),
            ROUND_BLOCK | CURLY_BLOCK => N::Named("Block", vec![Arg::Seq(caps.seq(0))]),
            INVOCATION => N::Named(
                "Invocation",
                vec![Arg::One(caps.one(0)), Arg::Seq(caps.seq(1))],
            ),
            INDEX => N::Named("Index", vec![Arg::One(caps.one(0)), Arg::Seq(caps.seq(1))]),
            LET => N::Named("Let", vec![Arg::One(caps.one(0)), Arg::One(caps.one(1))]),
            FN => N::Named("Fn", vec![Arg::Seq(caps.seq(0)), Arg::One(caps.one(1))]),
            // The lambda shorthand. Desugaring `$a` into a parameter list is the language's job,
            // not the parser's — here `in` is just a keyword taking one trailing element.
            IN => N::Named("In", vec![Arg::One(caps.one(0))]),
            IF_NO_BODY => return Err(LeyError::new(span, "'if' has no body")),
            STRAY_IF => return Err(LeyError::new(span, "stray 'if'")),
            ELSE_NO_IF => return Err(LeyError::new(span, "'else' without 'if'")),
            STRAY_ELSE => return Err(LeyError::new(span, "stray 'else'")),
            STRAY_STRUCT => return Err(LeyError::new(span, "stray 'struct'")),
            STRAY_IN => return Err(LeyError::new(span, "stray 'in'")),
            _ => unreachable!(),
        })
    }
}

fn lshow(src: &str) -> String {
    match parse(src, &lang(), &mut Lang) {
        Ok(n) => n.show(),
        Err(errors) => panic!(
            "unexpected errors:\n{}",
            errors
                .iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}

fn lerr(src: &str) -> String {
    match parse(src, &lang(), &mut Lang) {
        Ok(n) => panic!("expected an error, got {}", n.show()),
        Err(errors) => errors[0].message.clone(),
    }
}

/// The first fenced block in the readme with this info string, lifted out of the file itself so
/// the readme and the tests can't drift.
fn readme_block(info: &str) -> &'static str {
    let md = include_str!("../readme.md");
    let after = md
        .split_once(&format!("\n```{info}\n"))
        .unwrap_or_else(|| panic!("the readme has a ```{info} block"))
        .1;
    after
        .split_once("\n```")
        .expect("the readme's fence closes")
        .0
}

/// The readme prints the tree over several lines. Rejoin it: a line break stands in for the
/// single space between siblings, except right after an opening bracket or before a closing one,
/// where `show` puts nothing.
fn unwrapped(s: &str) -> String {
    let mut out = String::new();
    for line in s.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() && !out.ends_with(['(', '[']) && !line.starts_with([')', ']']) {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

/// Every line of the readme's example, under the rule table above. If the example changes, this
/// is where you find out.
#[test]
fn the_readme_example() {
    let want = concat!(
        "series(",
        // let a: bool = true
        "Let(operator(':' 'a' 'bool') 'true') ",
        "comment('prints nothing') ",
        // if a && !a { print("something") }
        "If1(operator('&&' 'a' unary('!' 'a')) ",
        "Block([Invocation('print' [str('something' '\"')])])) ",
        // let adder = fn a:Int b:Int to a + b — the params are bounded by the literal `to`.
        "Let('adder' Fn([operator(':' 'a' 'Int') operator(':' 'b' 'Int')] operator('+' 'a' 'b'))) ",
        // let inAdder = in $a + $b — `in`'s capture is trailing, so it is greedy over operators,
        // and `$` is an ordinary prefix operator.
        "Let('inAdder' In(operator('+' unary('$' 'a') unary('$' 'b')))) ",
        r#"comment('\n\talso prints nothing, because this isn\'t a programming language\n\tit\'s "#,
        r#"just a syntax\n\tyou could make it a programming language, if you wanted to\n') "#,
        // if !!a { print(f(1 2)) } else { print(error "what?") }
        "If(unary('!' unary('!' 'a')) ",
        "Block([Invocation('print' [Invocation('adder' ['1' '2'])])]) ",
        "Block([Invocation('print' [operator(':' 'to' 'error') str('what?' '\"')])])) ",
        // struct Person { … }
        "Struct('Person' [operator(':' 'name' 'Text') operator(':' 'birthDate' 'DateTime')]) ",
        // struct Point[N:Number] {x:N y:N} — `[N:Number]` is the postfix index rule, so the
        // whole of `Point[N:Number]` is the one element `$n` takes.
        "Struct(Index('Point' [operator(':' 'N' 'Number')]) ",
        "[operator(':' 'x' 'N') operator(':' 'y' 'N')])",
        ")",
    );
    assert_eq!(lshow(readme_block("python")), want);
    // And the readme prints that same tree, so it can't drift either.
    assert_eq!(unwrapped(readme_block("text")), want);
}

// --- the case the whole design turns on ------------------------------------

#[test]
fn rules_are_dispatched_mid_pratt() {
    // `if` fires at operand position inside `*`'s right operand, and its trailing capture takes
    // `2 * 9` whole. Nothing is regrouped afterwards.
    assert_eq!(
        lshow("2 * if false 4 else 2 * 9"),
        "series(operator('*' '2' If('false' '4' operator('*' '2' '9'))))"
    );
    // Once dispatched, a rule ignores the caller's binding power entirely.
    assert_eq!(
        lshow("-if c a else b"),
        "series(unary('-' If('c' 'a' 'b')))"
    );
}

// --- normal ----------------------------------------------------------------

#[test]
fn normal_1_commas_choose_between_infix_and_prefix() {
    assert_eq!(
        lshow("f(a -b)\nf(a, -b)"),
        "series(\
            Invocation('f' [operator('-' 'a' 'b')]) \
            Invocation('f' ['a' unary('-' 'b')]))"
    );
}

#[test]
fn normal_2_structs_and_else_if_chains() {
    let src = "\
struct Point {
    x: Int
    y: Int
}

if p.x < 0 { neg(p) } else if p.x == 0 { zero(p) } else { pos(p) }
";
    assert_eq!(
        lshow(src),
        "series(\
            Struct('Point' [operator(':' 'x' 'Int') operator(':' 'y' 'Int')]) \
            If(operator('<' operator('.' 'p' 'x') '0') \
                Block([Invocation('neg' ['p'])]) \
                If(operator('==' operator('.' 'p' 'x') '0') \
                    Block([Invocation('zero' ['p'])]) \
                    Block([Invocation('pos' ['p'])]))))"
    );
}

#[test]
fn a_literal_brace_destructures_but_a_capture_enforests() {
    // `struct $n { $f* }` keeps raw fields; the nested brace hits the Block rule.
    assert_eq!(
        lshow("struct S { x: { a } }"),
        "series(Struct('S' [operator(':' 'x' Block(['a']))]))"
    );
}

// --- adversarial -----------------------------------------------------------

#[test]
fn adversarial_1_a_line_break_is_not_a_comma() {
    // The postfix invocation rule reaches across the newline, because nothing is whitespace
    // sensitive. This is JavaScript's `(`-at-line-start hazard.
    assert_eq!(
        lshow("a = b\n(c d)"),
        "series(operator('=' 'a' Invocation('b' ['c' 'd'])))"
    );
    // The comma is the fix, and this is what it's for.
    assert_eq!(
        lshow("a = b,\n(c d)"),
        "series(operator('=' 'a' 'b') Block(['c' 'd']))"
    );
}

#[test]
fn adversarial_2_the_stray_block() {
    // R0/R1 fail at the `else` literal, R2 matches, and the second group just falls into the
    // series. Accepted, and meaningless. This is where a cut would earn its place.
    assert_eq!(
        lshow("if a { b } { c }"),
        "series(If1('a' Block(['b'])) Block(['c']))"
    );
}

#[test]
fn adversarial_3_the_bare_rule_is_what_reserves_the_keyword() {
    // Both ladders end in an unanchored bare rule, so both report rather than degrading.
    assert_eq!(lerr("struct = 3"), "stray 'struct'");
    assert_eq!(lerr("if = 3"), "stray 'if'");

    // Drop the bare rule and the atom degrades to an ordinary identifier instead.
    let open_ended = Config::default().with_rules(vec![Rule::prefix(STRUCT, "struct $n { $f* }")]);
    let n = parse("struct = 3", &open_ended, &mut Lang).unwrap();
    assert_eq!(n.show(), "series(operator('=' 'struct' '3'))");
}

#[test]
fn adversarial_4_the_c_programmers_if() {
    // `$c` takes `(a)` as a Block and then the invocation rule calls it, so nothing is left for
    // the body. The message is true and completely misleading.
    assert_eq!(lerr("if (a) (b)"), "'if' has no body");
    // Writing the parens into the pattern fixes it.
    let c_ish = Config::default().with_rules(vec![
        Rule::prefix(IF1, "if ( $c ) $t"),
        Rule::prefix(CURLY_BLOCK, "{ $e* }"),
        Rule::postfix(INVOCATION, "( $a* )"),
    ]);
    let n = parse("if (a) { b }", &c_ish, &mut Lang).unwrap();
    assert_eq!(n.show(), "series(If1('a' Block(['b'])))");
}

// --- the rest of the ladder ------------------------------------------------

#[test]
fn error_ladders() {
    assert_eq!(lerr("if a"), "'if' has no body");
    assert_eq!(lerr("f(if a)"), "'if' has no body");
    // A comma counts as end of scope, so the partial rule still fires.
    assert_eq!(lerr("if a, b"), "'if' has no body");
    assert_eq!(lerr("else"), "stray 'else'");
    assert_eq!(lerr("else c"), "'else' without 'if'");
}

#[test]
fn a_trailing_capture_stops_at_juxtaposition_and_at_commas() {
    assert_eq!(lshow("if c t else b d"), "series(If('c' 't' 'b') 'd')");
    assert_eq!(lshow("if c t else b, d"), "series(If('c' 't' 'b') 'd')");
    // But it is greedy over operators.
    assert_eq!(
        lshow("if c t else b + 1"),
        "series(If('c' 't' operator('+' 'b' '1')))"
    );
}

#[test]
fn a_sequence_stops_at_the_literal_that_follows_it() {
    // `fn $a* to $b`. Without the bound, `$a*` would run to the end of the scope and the `to`
    // could never match.
    assert_eq!(lshow("fn a b to c"), "series(Fn(['a' 'b'] 'c'))");
    assert_eq!(lshow("fn a:b, b:c to a + b"), {
        "series(Fn([operator(':' 'a' 'b') operator(':' 'b' 'c')] operator('+' 'a' 'b')))"
    });
    // Still greedy where nothing follows it.
    assert_eq!(lshow("{ a b }"), "series(Block(['a' 'b']))");
}

#[test]
fn a_capture_wont_eat_a_literal_from_its_own_pattern() {
    // Without the guard, `$t` would swallow `else` and R0 could never match.
    assert_eq!(lshow("if a b else c"), "series(If('a' 'b' 'c'))");
}

#[test]
fn the_in_lambda_is_just_a_keyword_and_a_prefix_operator() {
    // The body is a trailing capture, so it is greedy over operators but still one element.
    assert_eq!(
        lshow("in $a + $b"),
        "series(In(operator('+' unary('$' 'a') unary('$' 'b'))))"
    );
    // `$` binds tighter than any infix operator, so `$a.x` is a field of the parameter.
    assert_eq!(
        lshow("f(in $a.x)"),
        "series(Invocation('f' [In(operator('.' unary('$' 'a') 'x'))]))"
    );
    // Juxtaposition ends it, like every other trailing capture.
    assert_eq!(lshow("map(xs in $a b)"), {
        "series(Invocation('map' ['xs' In(unary('$' 'a')) 'b']))"
    });
    // And the bare rule at the bottom of the ladder is what reserves the word.
    assert_eq!(lerr("in"), "stray 'in'");
    assert_eq!(lerr("in = 3"), "stray 'in'");
}

#[test]
fn invocation_chains_and_binds_tighter_than_operators() {
    assert_eq!(
        lshow("a + f(x)"),
        "series(operator('+' 'a' Invocation('f' ['x'])))"
    );
    assert_eq!(
        lshow("f(a)(b)"),
        "series(Invocation(Invocation('f' ['a']) ['b']))"
    );
}

#[test]
#[should_panic(expected = "adjacent sequence captures")]
fn ambiguous_patterns_are_rejected_when_the_table_is_built() {
    Rule::prefix(0, "weird $a* $b*");
}
