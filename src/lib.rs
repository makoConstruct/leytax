//! leytax: a parser for programming languages with nice but ordinary syntax.
//!
//! See readme.md. Two phases: [`scan`] turns text into a tree of [`Item`]s without consulting the
//! operator table or the rules, then enforestation turns an item list into nodes on demand, with
//! match rules dispatched from inside the Pratt loop.

// The Ast is boxed uniformly, including inside vecs, so consumers can move subtrees around
// without caring which field they came out of.
#![allow(clippy::vec_box)]

/// A separate, compact re-implementation of everything below. Same API, same tests.
pub mod compact;

use std::collections::HashMap;
use std::fmt;

// ---------------------------------------------------------------------------
// Spans and errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub from: usize,
    pub to: usize,
}

impl Span {
    pub fn new(from: usize, to: usize) -> Self {
        Span { from, to }
    }
    fn to_(self, other: Span) -> Span {
        Span::new(self.from, other.to)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeyError {
    pub span: Span,
    pub message: String,
}

impl LeyError {
    pub fn new(span: Span, message: impl Into<String>) -> Self {
        LeyError { span, message: message.into() }
    }
}

impl fmt::Display for LeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}: {}", self.span.from, self.span.to, self.message)
    }
}

// ---------------------------------------------------------------------------
// Items — the output of scanning
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Atom { text: String, span: Span },
    Op { text: String, span: Span },
    Str { kind: char, v: String, span: Span },
    /// `,`. A hard interrupter. Never reaches the output.
    Comma { span: Span },
    /// Contents are unparsed. `comments` are the comments found directly at this level, lifted
    /// out of `items` so they can't interfere with rule matching, and merged back into the
    /// enforested output by span.
    Group { kind: char, items: Vec<Item>, comments: Vec<(Span, String)>, span: Span },
}

impl Item {
    pub fn span(&self) -> Span {
        match self {
            Item::Atom { span, .. }
            | Item::Op { span, .. }
            | Item::Str { span, .. }
            | Item::Comma { span }
            | Item::Group { span, .. } => *span,
        }
    }
}

// ---------------------------------------------------------------------------
// Operator table
// ---------------------------------------------------------------------------

/// Left-associative operators bind more tightly on the right, so a following operator of equal
/// precedence loses the fight for the operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bp {
    pub left: u16,
    pub right: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assoc {
    Left,
    Right,
}

impl Bp {
    pub fn of(level: u16, assoc: Assoc) -> Bp {
        match assoc {
            Assoc::Left => Bp { left: level * 2 + 1, right: level * 2 + 2 },
            Assoc::Right => Bp { left: level * 2 + 2, right: level * 2 + 1 },
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fixity {
    pub infix: Option<Bp>,
    /// Binding power of the operand of a prefix use. `None` means it can't be used as a prefix.
    pub prefix: Option<u16>,
}

/// The characters an operator may be made of. `#` is reserved for comments, `,` for the
/// interrupter, and the quote and bracket characters are taken.
pub const DEFAULT_OPERATOR_CHARS: &str = "!$%&*+-./:;<=>?@\\^|~";

#[derive(Debug, Clone)]
pub struct OperatorTable {
    ops: HashMap<String, Fixity>,
    op_chars: [bool; 128],
    longest: usize,
}

impl OperatorTable {
    pub fn new() -> Self {
        let mut op_chars = [false; 128];
        for c in DEFAULT_OPERATOR_CHARS.chars() {
            op_chars[c as usize] = true;
        }
        OperatorTable { ops: HashMap::new(), op_chars, longest: 0 }
    }

    /// Register infix operators at `level`. Higher levels bind more tightly.
    pub fn infix(mut self, level: u16, assoc: Assoc, ops: &[&str]) -> Self {
        for op in ops {
            self.entry(op).infix = Some(Bp::of(level, assoc));
        }
        self
    }

    /// Register prefix (unary) operators at `level`.
    pub fn prefix(mut self, level: u16, ops: &[&str]) -> Self {
        for op in ops {
            self.entry(op).prefix = Some(level * 2 + 1);
        }
        self
    }

    fn entry(&mut self, op: &str) -> &mut Fixity {
        for c in op.chars() {
            assert!(
                (c as usize) < 128 && self.op_chars[c as usize],
                "'{c}' is not an operator character, so the operator {op:?} could never be scanned"
            );
        }
        self.longest = self.longest.max(op.len());
        self.ops.entry(op.to_string()).or_default()
    }

    pub fn fixity(&self, op: &str) -> Fixity {
        self.ops.get(op).copied().unwrap_or_default()
    }

    pub fn knows(&self, op: &str) -> bool {
        self.ops.contains_key(op)
    }

    pub fn is_operator_char(&self, c: char) -> bool {
        (c as usize) < 128 && self.op_chars[c as usize]
    }
}

impl Default for OperatorTable {
    /// A conventional table, roughly C-shaped, that suits most languages.
    fn default() -> Self {
        OperatorTable::new()
            .infix(1, Assoc::Right, &["=", "->", "=>", ":="])
            .infix(2, Assoc::Left, &[":"])
            .infix(3, Assoc::Left, &["|", "||"])
            .infix(4, Assoc::Left, &["&", "&&"])
            .infix(5, Assoc::Left, &["==", "!=", "<", ">", "<=", ">="])
            .infix(6, Assoc::Left, &["+", "-"])
            .infix(7, Assoc::Left, &["*", "/", "%"])
            .infix(9, Assoc::Left, &["."])
            .prefix(8, &["-", "+", "!", "@", "*", "&"])
    }
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pat {
    /// A literal atom, eg `else`.
    Atom(String),
    /// A literal operator, eg `=`.
    Op(String),
    /// `$x` — one series element.
    One,
    /// `$x*` — a sequence, running to the end of its scope or to the literal that follows it.
    Seq,
    /// `{` — destructure a group of this kind. Runs to the matching [`Pat::Close`].
    Open(char),
    Close,
    /// `@eos` — end of the enclosing group, or a comma.
    Eos,
    /// `!` — past here, failure is reported rather than falling through to the next rule.
    Cut,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub id: u16,
    pub trigger: RuleTrigger,
    pub pat: Vec<Pat>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleTrigger {
    Atom(String),
    Group(char),
    PostGroup(char),
}

impl Rule {
    /// A rule that fires at operand position. Keyed on its first element, which must be a literal
    /// atom or a group.
    pub fn prefix(id: u16, pattern: &str) -> Rule {
        let pat = parse_pattern(pattern);
        let trigger = match pat.first() {
            Some(Pat::Atom(a)) => RuleTrigger::Atom(a.clone()),
            Some(Pat::Open(k)) => RuleTrigger::Group(*k),
            _ => panic!("a prefix rule must start with a literal atom or a group: {pattern:?}"),
        };
        Rule { id, trigger, pat }.checked(pattern)
    }

    /// A rule that fires with an expression already parsed to its left. That expression becomes
    /// capture 0. Must start with a group.
    pub fn postfix(id: u16, pattern: &str) -> Rule {
        let pat = parse_pattern(pattern);
        let trigger = match pat.first() {
            Some(Pat::Open(k)) => RuleTrigger::PostGroup(*k),
            _ => panic!("a postfix rule must start with a group: {pattern:?}"),
        };
        Rule { id, trigger, pat }.checked(pattern)
    }

    fn checked(self, pattern: &str) -> Rule {
        // Two adjacent sequence captures have no determinate split.
        for w in self.pat.windows(2) {
            assert!(
                w != [Pat::Seq, Pat::Seq],
                "two adjacent sequence captures are ambiguous: {pattern:?}"
            );
        }
        self
    }
}

/// Pattern elements are whitespace separated: `struct $n { $f* }`.
fn parse_pattern(pattern: &str) -> Vec<Pat> {
    let mut pat = Vec::new();
    for tok in pattern.split_whitespace() {
        pat.push(match tok {
            "@eos" => Pat::Eos,
            "!" => Pat::Cut,
            "(" | "[" | "{" => Pat::Open(tok.chars().next().unwrap()),
            ")" | "]" | "}" => Pat::Close,
            _ if tok.starts_with('$') => {
                if tok.ends_with('*') { Pat::Seq } else { Pat::One }
            }
            _ if tok.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') => {
                Pat::Atom(tok.to_string())
            }
            _ => Pat::Op(tok.to_string()),
        });
    }
    pat
}

// ---------------------------------------------------------------------------
// Captures and the Builder
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum Cap<N> {
    One(N),
    Seq(Vec<N>),
}

/// A rule's captures, in pattern order. For a postfix rule, capture 0 is the expression that was
/// to its left.
#[derive(Debug)]
pub struct Caps<N> {
    slots: Vec<Cap<N>>,
}

impl<N> Caps<N> {
    pub fn len(&self) -> usize {
        self.slots.len()
    }
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
    /// Take the `i`th capture, which must be a `$x`.
    pub fn one(&mut self, i: usize) -> N {
        match std::mem::replace(&mut self.slots[i], Cap::Seq(Vec::new())) {
            Cap::One(n) => n,
            Cap::Seq(_) => panic!("capture {i} is a sequence, not a single element"),
        }
    }
    /// Take the `i`th capture, which must be a `$x*`.
    pub fn seq(&mut self, i: usize) -> Vec<N> {
        match std::mem::replace(&mut self.slots[i], Cap::Seq(Vec::new())) {
            Cap::Seq(v) => v,
            Cap::One(_) => panic!("capture {i} is a single element, not a sequence"),
        }
    }
}

/// Supply constructors for the primitives and one handler for your rules, and `parse` gives you
/// your own tree. No dynamic dispatch: `B` is monomorphised at the call.
pub trait Builder {
    type Node;
    fn atom(&mut self, s: &str, span: Span) -> Result<Self::Node, LeyError>;
    fn str(&mut self, kind: char, v: &str, span: Span) -> Result<Self::Node, LeyError>;
    fn comment(&mut self, v: &str, span: Span) -> Result<Self::Node, LeyError>;
    fn unary(&mut self, op: &str, v: Self::Node, span: Span) -> Result<Self::Node, LeyError>;
    fn operator(
        &mut self,
        op: &str,
        l: Self::Node,
        r: Self::Node,
        span: Span,
    ) -> Result<Self::Node, LeyError>;
    fn paren(
        &mut self,
        kind: char,
        contents: Vec<Self::Node>,
        span: Span,
    ) -> Result<Self::Node, LeyError>;
    fn series(&mut self, contents: Vec<Self::Node>, span: Span) -> Result<Self::Node, LeyError>;
    fn rule(
        &mut self,
        id: u16,
        caps: Caps<Self::Node>,
        span: Span,
    ) -> Result<Self::Node, LeyError> {
        let _ = caps;
        Err(LeyError::new(span, format!("no handler for rule {id}")))
    }
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub operators: OperatorTable,
    pub rules: Vec<Rule>,
}

impl Config {
    pub fn with_rules(mut self, rules: Vec<Rule>) -> Self {
        self.rules = rules;
        self
    }
}

pub fn parse<B: Builder>(
    src: &str,
    cfg: &Config,
    b: &mut B,
) -> Result<B::Node, Vec<LeyError>> {
    let mut errors = Vec::new();
    let root = scan(src, &cfg.operators, &mut errors);
    let Item::Group { items, comments, span, .. } = &root else { unreachable!() };

    let mut ctx = Ctx { cfg, b, errors: &mut errors };
    let contents = ctx.group_contents(items, comments);
    let node = contents.map(|c| ctx.b.series(c.into_iter().map(|s| s.n).collect(), *span));

    match node {
        Some(Ok(n)) if errors.is_empty() => Ok(n),
        Some(Err(e)) => {
            errors.push(e);
            Err(errors)
        }
        _ => Err(errors),
    }
}

/// Parse to the built-in [`LeyAst`], with no match rules.
pub fn parse_default(src: &str) -> Result<Box<LeyAst>, Vec<LeyError>> {
    parse(src, &Config::default(), &mut LeyAstBuilder)
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

struct Frame {
    kind: char,
    open_at: usize,
    items: Vec<Item>,
    comments: Vec<(Span, String)>,
}

fn closer_of(open: char) -> char {
    match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        _ => unreachable!(),
    }
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Text to a tree of items. Does not consult the operator table's precedences or the rules — the
/// table is used only to know which characters and sequences are operators.
pub fn scan(src: &str, t: &OperatorTable, errors: &mut Vec<LeyError>) -> Item {
    let mut sc = Scanner { s: src, i: 0, t, errors };
    let mut frames =
        vec![Frame { kind: '\0', open_at: 0, items: Vec::new(), comments: Vec::new() }];

    while let Some(c) = sc.peek() {
        match c {
            _ if c.is_whitespace() => sc.i += c.len_utf8(),
            '#' => {
                let (span, v) = sc.comment();
                frames.last_mut().unwrap().comments.push((span, v));
            }
            '"' | '\'' | '`' => {
                let it = sc.string(c);
                frames.last_mut().unwrap().items.push(it);
            }
            ',' => {
                sc.i += 1;
                let span = Span::new(sc.i - 1, sc.i);
                frames.last_mut().unwrap().items.push(Item::Comma { span });
            }
            '(' | '[' | '{' => {
                frames.push(Frame {
                    kind: c,
                    open_at: sc.i,
                    items: Vec::new(),
                    comments: Vec::new(),
                });
                sc.i += 1;
            }
            ')' | ']' | '}' => {
                let end = sc.i + 1;
                sc.i = end;
                if frames.len() == 1 {
                    sc.error(Span::new(end - 1, end), format!("'{c}' closes nothing"));
                    continue;
                }
                let f = frames.pop().unwrap();
                if closer_of(f.kind) != c {
                    let (kind, open_at) = (f.kind, f.open_at);
                    sc.error(
                        Span::new(end - 1, end),
                        format!("'{c}' doesn't close the '{kind}' at {open_at}"),
                    );
                }
                frames.last_mut().unwrap().items.push(Item::Group {
                    kind: f.kind,
                    items: f.items,
                    comments: f.comments,
                    span: Span::new(f.open_at, end),
                });
            }
            _ if sc.t.is_operator_char(c) => {
                let ops = sc.operators();
                frames.last_mut().unwrap().items.extend(ops);
            }
            _ if is_ident(c) => {
                let it = sc.atom();
                frames.last_mut().unwrap().items.push(it);
            }
            _ => {
                let span = Span::new(sc.i, sc.i + c.len_utf8());
                sc.error(span, format!("unexpected character {c:?}"));
                sc.i += c.len_utf8();
            }
        }
    }

    while frames.len() > 1 {
        let f = frames.pop().unwrap();
        sc.error(
            Span::new(f.open_at, src.len()),
            format!("'{}' is never closed", f.kind),
        );
        frames.last_mut().unwrap().items.push(Item::Group {
            kind: f.kind,
            items: f.items,
            comments: f.comments,
            span: Span::new(f.open_at, src.len()),
        });
    }

    let root = frames.pop().unwrap();
    Item::Group {
        kind: '\0',
        items: root.items,
        comments: root.comments,
        span: Span::new(0, src.len()),
    }
}

struct Scanner<'a> {
    s: &'a str,
    i: usize,
    t: &'a OperatorTable,
    errors: &'a mut Vec<LeyError>,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn peek_at(&self, i: usize) -> Option<char> {
        self.s.get(i..).and_then(|r| r.chars().next())
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.errors.push(LeyError::new(span, message));
    }

    /// `# to end of line`, or `#{ nesting block }` (any bracket may be used).
    fn comment(&mut self) -> (Span, String) {
        let from = self.i;
        self.i += 1;
        let v = match self.peek() {
            Some(open @ ('(' | '[' | '{')) => {
                let close = closer_of(open);
                self.i += 1;
                let start = self.i;
                let mut depth = 1usize;
                let mut found = None;
                while let Some(c) = self.peek() {
                    self.i += c.len_utf8();
                    if c == open {
                        depth += 1;
                    } else if c == close {
                        depth -= 1;
                        if depth == 0 {
                            found = Some(self.s[start..self.i - c.len_utf8()].to_string());
                            break;
                        }
                    }
                }
                found.unwrap_or_else(|| {
                    self.errors.push(LeyError::new(
                        Span::new(from, self.i),
                        "unterminated block comment",
                    ));
                    self.s[start..].to_string()
                })
            }
            _ => {
                let start = self.i;
                while let Some(c) = self.peek() {
                    if c == '\n' {
                        break;
                    }
                    self.i += c.len_utf8();
                }
                self.s[start..self.i].trim_start().to_string()
            }
        };
        (Span::new(from, self.i), v)
    }

    /// Strings run over lines. A newline immediately after the opening quote is dropped, so a
    /// block of text can start on its own line.
    fn string(&mut self, quote: char) -> Item {
        let from = self.i;
        self.i += quote.len_utf8();
        if self.peek() == Some('\r') {
            self.i += 1;
        }
        if self.peek() == Some('\n') {
            self.i += 1;
        }
        let mut v = String::new();
        loop {
            let Some(c) = self.peek() else {
                self.error(Span::new(from, self.i), format!("unterminated {quote} string"));
                break;
            };
            self.i += c.len_utf8();
            if c == quote {
                break;
            }
            if c == '\\' {
                let Some(e) = self.peek() else { continue };
                self.i += e.len_utf8();
                v.push(match e {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    '0' => '\0',
                    other => other,
                });
            } else {
                v.push(c);
            }
        }
        Item::Str { kind: quote, v, span: Span::new(from, self.i) }
    }

    /// A run of operator characters, split greedily into the longest registered operators. The
    /// table is closed, so anything left over is an error rather than a synthesised operator.
    fn operators(&mut self) -> Vec<Item> {
        let from = self.i;
        while let Some(c) = self.peek() {
            if !self.t.is_operator_char(c) {
                break;
            }
            self.i += c.len_utf8();
        }
        let run = &self.s[from..self.i];
        let mut out = Vec::new();
        let mut p = 0;
        while p < run.len() {
            let limit = (p + self.t.longest).min(run.len());
            let found = (p + 1..=limit)
                .rev()
                .find(|&e| run.is_char_boundary(e) && self.t.knows(&run[p..e]));
            match found {
                Some(e) => {
                    out.push(Item::Op {
                        text: run[p..e].to_string(),
                        span: Span::new(from + p, from + e),
                    });
                    p = e;
                }
                None => {
                    let e = p + run[p..].chars().next().unwrap().len_utf8();
                    self.errors.push(LeyError::new(
                        Span::new(from + p, from + e),
                        format!("{:?} is not a registered operator", &run[p..e]),
                    ));
                    p = e;
                }
            }
        }
        out
    }

    fn atom(&mut self) -> Item {
        let from = self.i;
        let numeric = self.peek().is_some_and(|c| c.is_ascii_digit());
        while let Some(c) = self.peek() {
            if is_ident(c) {
                self.i += c.len_utf8();
            } else if numeric
                && c == '.'
                && self.peek_at(self.i + 1).is_some_and(|d| d.is_ascii_digit())
            {
                // `2.5` is one atom, but `a.b` is a `.` operator.
                self.i += 1;
            } else {
                break;
            }
        }
        Item::Atom { text: self.s[from..self.i].to_string(), span: Span::new(from, self.i) }
    }
}

// ---------------------------------------------------------------------------
// Enforestation
// ---------------------------------------------------------------------------

/// A node plus the span of the items it came from. The builder's nodes are opaque to us, so we
/// have to carry spans alongside.
struct Sp<N> {
    span: Span,
    n: N,
}

struct Cursor<'a> {
    items: &'a [Item],
    i: usize,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<&'a Item> {
        self.items.get(self.i)
    }
    /// End of the enclosing group, or a comma. Both end a scope.
    fn at_eos(&self) -> bool {
        matches!(self.peek(), None | Some(Item::Comma { .. }))
    }
    /// Whether the next item is the literal this pattern element asks for. Only literals can
    /// bound a sequence; anything else leaves it running to the end of the scope.
    fn at_literal(&self, p: &Pat) -> bool {
        match (p, self.peek()) {
            (Pat::Atom(a), Some(Item::Atom { text, .. })) => text == a,
            (Pat::Op(o), Some(Item::Op { text, .. })) => text == o,
            _ => false,
        }
    }
}

struct Ctx<'a, B: Builder> {
    cfg: &'a Config,
    b: &'a mut B,
    errors: &'a mut Vec<LeyError>,
}

impl<B: Builder> Ctx<'_, B> {
    fn build(&mut self, r: Result<B::Node, LeyError>) -> Option<B::Node> {
        match r {
            Ok(n) => Some(n),
            Err(e) => {
                self.errors.push(e);
                None
            }
        }
    }

    /// Enforest a group's items into its contents, putting the comments back by span.
    fn group_contents(
        &mut self,
        items: &[Item],
        comments: &[(Span, String)],
    ) -> Option<Vec<Sp<B::Node>>> {
        let mut c = Cursor { items, i: 0 };
        let mut out = self.elements(&mut c)?;
        for (span, v) in comments {
            let n = self.b.comment(v, *span);
            out.push(Sp { span: *span, n: self.build(n)? });
        }
        out.sort_by_key(|s| s.span.from);
        Some(out)
    }

    /// The series: expressions until the items run out, commas skipped.
    fn elements(&mut self, c: &mut Cursor) -> Option<Vec<Sp<B::Node>>> {
        let mut out = Vec::new();
        loop {
            while matches!(c.peek(), Some(Item::Comma { .. })) {
                c.i += 1;
            }
            if c.peek().is_none() {
                return Some(out);
            }
            let before = c.i;
            out.push(self.expr(c, 0)?);
            if c.i == before {
                // Nothing consumed; bail rather than spin.
                return Some(out);
            }
        }
    }

    fn expr(&mut self, c: &mut Cursor, min_bp: u16) -> Option<Sp<B::Node>> {
        let mut lhs = self.operand(c)?;

        // Anything but an infix operator or a postfix rule here means juxtaposition, which ends
        // this expression and begins the next one in the series. That includes a prefix-only
        // operator, which is what makes `@a @b` two elements, not one.
        loop {
            match c.peek() {
                Some(Item::Op { text, span }) => {
                    let (op, op_span) = (text.clone(), *span);
                    let Some(bp) = self.cfg.operators.fixity(&op).infix else { break };
                    if bp.left <= min_bp {
                        break;
                    }
                    c.i += 1;
                    let Some(r) = self.expr(c, bp.right) else {
                        self.errors.push(LeyError::new(
                            op_span,
                            format!("'{op}' is missing its right operand"),
                        ));
                        break;
                    };
                    let span = lhs.span.to_(r.span);
                    let n = self.b.operator(&op, lhs.n, r.n, span);
                    lhs = Sp { span, n: self.build(n)? };
                }
                // Postfix rules bind tighter than every operator, so no binding power is
                // consulted here — this is what makes `a + f(x)` call `f`, not `a + f`.
                Some(Item::Group { kind, .. }) => {
                    match self.try_rules(c, RuleTrigger::PostGroup(*kind), Some(lhs)) {
                        Ok(n) => lhs = n?,
                        Err(back) => {
                            lhs = back.expect("a postfix trigger always lends its lhs back");
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    /// Operand position. Rules get first refusal, before the item is treated as a value.
    fn operand(&mut self, c: &mut Cursor) -> Option<Sp<B::Node>> {
        let item = c.peek()?;
        match item {
            Item::Comma { .. } => None,
            Item::Atom { text, span } => {
                let (text, span) = (text.clone(), *span);
                match self.try_rules(c, RuleTrigger::Atom(text.clone()), None) {
                    Ok(n) => n,
                    // Every rule keyed on this atom failed, so it degrades to a plain atom.
                    Err(_) => {
                        c.i += 1;
                        let n = self.b.atom(&text, span);
                        Some(Sp { span, n: self.build(n)? })
                    }
                }
            }
            Item::Str { kind, v, span } => {
                let (kind, v, span) = (*kind, v.clone(), *span);
                c.i += 1;
                let n = self.b.str(kind, &v, span);
                Some(Sp { span, n: self.build(n)? })
            }
            Item::Op { text, span } => {
                let (op, op_span) = (text.clone(), *span);
                c.i += 1;
                let fixity = self.cfg.operators.fixity(&op);
                let Some(bp) = fixity.prefix else {
                    self.errors.push(LeyError::new(
                        op_span,
                        format!("'{op}' is not a prefix operator"),
                    ));
                    return None;
                };
                let v = self.expr(c, bp)?;
                let span = op_span.to_(v.span);
                let n = self.b.unary(&op, v.n, span);
                Some(Sp { span, n: self.build(n)? })
            }
            Item::Group { kind, .. } => {
                let kind = *kind;
                match self.try_rules(c, RuleTrigger::Group(kind), None) {
                    Ok(n) => n,
                    Err(_) => {
                        let Some(Item::Group { items, comments, span, .. }) = c.peek() else {
                            unreachable!()
                        };
                        let span = *span;
                        c.i += 1;
                        let contents = self.group_contents(items, comments)?;
                        let n = self.b.paren(
                            kind,
                            contents.into_iter().map(|s| s.n).collect(),
                            span,
                        );
                        Some(Sp { span, n: self.build(n)? })
                    }
                }
            }
        }
    }

    /// Try every rule with this trigger, in table order.
    ///
    /// `Ok(_)` means a rule matched (possibly failing to build). `Err(lhs)` means none did, and
    /// gives the caller back the left-hand side it lent us.
    #[allow(clippy::type_complexity)]
    fn try_rules(
        &mut self,
        c: &mut Cursor,
        trigger: RuleTrigger,
        lhs: Option<Sp<B::Node>>,
    ) -> Result<Option<Sp<B::Node>>, Option<Sp<B::Node>>> {
        // An independent handle on the config, so borrowing a rule doesn't borrow `self`.
        let cfg = self.cfg;
        if !cfg.rules.iter().any(|r| r.trigger == trigger) {
            return Err(lhs);
        }
        let start = c.i;
        let start_span = c.items.get(start).map(|i| i.span());
        // A postfix rule's capture 0 is the expression to its left, so it is spent on the first
        // rule that matches. Rules that fail can't have consumed it.
        let mut lhs = lhs;

        for rule in cfg.rules.iter() {
            if rule.trigger != trigger {
                continue;
            }
            c.i = start;
            let mut caps: Vec<Cap<B::Node>> = Vec::new();
            let lhs_span = lhs.as_ref().map(|s| s.span);
            if let Some(l) = lhs.take() {
                caps.push(Cap::One(l.n));
            }

            let mut cut = false;
            if self.run_pat(c, &rule.pat, &mut caps, &mut cut) {
                let id = rule.id;
                let from = lhs_span.or(start_span).map_or(0, |s| s.from);
                let to = c
                    .items
                    .get(c.i.saturating_sub(1))
                    .map_or(from, |i| i.span().to);
                let span = Span::new(from, to.max(from));
                let n = self.b.rule(id, Caps { slots: caps }, span);
                return Ok(self.build(n).map(|n| Sp { span, n }));
            }
            // Failed. Put the borrowed left-hand side back for the next rule.
            if let Some(span) = lhs_span
                && !caps.is_empty()
                && let Cap::One(n) = caps.remove(0)
            {
                lhs = Some(Sp { span, n });
            }
            if cut {
                let span = c.peek().map_or_else(
                    || start_span.unwrap_or(Span::new(0, 0)),
                    |i| i.span(),
                );
                self.errors.push(LeyError::new(span, "unexpected, after committing to this form"));
                return Ok(None);
            }
        }
        c.i = start;
        Err(lhs)
    }

    fn run_pat<'i>(
        &mut self,
        c: &mut Cursor<'i>,
        pat: &[Pat],
        caps: &mut Vec<Cap<B::Node>>,
        cut: &mut bool,
    ) -> bool {
        let mut k = 0;
        while k < pat.len() {
            match &pat[k] {
                Pat::Cut => *cut = true,
                Pat::Eos => {
                    if !c.at_eos() {
                        return false;
                    }
                }
                Pat::Atom(a) => match c.peek() {
                    Some(Item::Atom { text, .. }) if text == a => c.i += 1,
                    _ => return false,
                },
                Pat::Op(o) => match c.peek() {
                    Some(Item::Op { text, .. }) if text == o => c.i += 1,
                    _ => return false,
                },
                Pat::One => {
                    // A capture won't consume an atom that appears as a literal later in this
                    // pattern, so `else` is a reserved word inside the `if` rule and nowhere else.
                    if let Some(Item::Atom { text, .. }) = c.peek()
                        && pat[k + 1..].iter().any(|p| matches!(p, Pat::Atom(a) if a == text))
                    {
                        return false;
                    }
                    // A capture followed by a literal operator stops before it; otherwise
                    // juxtaposition is the only bound.
                    let min_bp = match pat.get(k + 1) {
                        Some(Pat::Op(o)) => {
                            self.cfg.operators.fixity(o).infix.map_or(0, |bp| bp.left)
                        }
                        _ => 0,
                    };
                    let before = self.errors.len();
                    match self.expr(c, min_bp) {
                        Some(e) => caps.push(Cap::One(e.n)),
                        None => {
                            self.errors.truncate(before);
                            return false;
                        }
                    }
                }
                Pat::Seq => {
                    // A sequence runs to the end of its scope, or to the literal that follows it.
                    // As with a singular capture, a following operator also bounds each element.
                    let stop = pat.get(k + 1);
                    let min_bp = match stop {
                        Some(Pat::Op(o)) => {
                            self.cfg.operators.fixity(o).infix.map_or(0, |bp| bp.left)
                        }
                        _ => 0,
                    };
                    let mut v = Vec::new();
                    loop {
                        while matches!(c.peek(), Some(Item::Comma { .. })) {
                            c.i += 1;
                        }
                        if c.peek().is_none() || stop.is_some_and(|p| c.at_literal(p)) {
                            break;
                        }
                        let before = c.i;
                        let errs = self.errors.len();
                        match self.expr(c, min_bp) {
                            Some(e) => v.push(e.n),
                            None => {
                                self.errors.truncate(errs);
                                return false;
                            }
                        }
                        if c.i == before {
                            break;
                        }
                    }
                    caps.push(Cap::Seq(v));
                }
                Pat::Open(kind) => {
                    let close = matching_close(pat, k);
                    let Some(Item::Group { kind: gk, items, comments, .. }) = c.peek() else {
                        return false;
                    };
                    if gk != kind {
                        return false;
                    }
                    // Comments inside a destructured group are dropped: the rule decides the
                    // shape here, and there is no series for them to sit in.
                    let _ = comments;
                    let mut inner = Cursor { items, i: 0 };
                    if !self.run_pat(&mut inner, &pat[k + 1..close], caps, cut) {
                        return false;
                    }
                    if inner.peek().is_some() {
                        return false;
                    }
                    c.i += 1;
                    k = close;
                }
                Pat::Close => unreachable!("Close is consumed by its Open"),
            }
            k += 1;
        }
        true
    }
}

fn matching_close(pat: &[Pat], open: usize) -> usize {
    let mut depth = 0usize;
    for (i, p) in pat.iter().enumerate().skip(open) {
        match p {
            Pat::Open(_) => depth += 1,
            Pat::Close => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced group in pattern")
}

// ---------------------------------------------------------------------------
// The built-in tree
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct LeyAst {
    pub v: LeyAstVar,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LeyAstVar {
    Series(Vec<Box<LeyAst>>),
    Atom(String),
    Str { kind: char, v: String },
    Unary { op: String, v: Box<LeyAst> },
    Operator { op: String, l: Box<LeyAst>, r: Box<LeyAst> },
    Comment(String),
    Paren { kind: char, contents: Vec<Box<LeyAst>> },
}

pub struct LeyAstBuilder;

impl Builder for LeyAstBuilder {
    type Node = Box<LeyAst>;
    fn atom(&mut self, s: &str, span: Span) -> Result<Self::Node, LeyError> {
        Ok(Box::new(LeyAst { v: LeyAstVar::Atom(s.to_string()), span }))
    }
    fn str(&mut self, kind: char, v: &str, span: Span) -> Result<Self::Node, LeyError> {
        Ok(Box::new(LeyAst { v: LeyAstVar::Str { kind, v: v.to_string() }, span }))
    }
    fn comment(&mut self, v: &str, span: Span) -> Result<Self::Node, LeyError> {
        Ok(Box::new(LeyAst { v: LeyAstVar::Comment(v.to_string()), span }))
    }
    fn unary(&mut self, op: &str, v: Self::Node, span: Span) -> Result<Self::Node, LeyError> {
        Ok(Box::new(LeyAst { v: LeyAstVar::Unary { op: op.to_string(), v }, span }))
    }
    fn operator(
        &mut self,
        op: &str,
        l: Self::Node,
        r: Self::Node,
        span: Span,
    ) -> Result<Self::Node, LeyError> {
        Ok(Box::new(LeyAst { v: LeyAstVar::Operator { op: op.to_string(), l, r }, span }))
    }
    fn paren(
        &mut self,
        kind: char,
        contents: Vec<Self::Node>,
        span: Span,
    ) -> Result<Self::Node, LeyError> {
        Ok(Box::new(LeyAst { v: LeyAstVar::Paren { kind, contents }, span }))
    }
    fn series(&mut self, contents: Vec<Self::Node>, span: Span) -> Result<Self::Node, LeyError> {
        Ok(Box::new(LeyAst { v: LeyAstVar::Series(contents), span }))
    }
}

pub fn quoted(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

impl LeyAst {
    /// The compact notation used in the readme and tests.
    pub fn show(&self) -> String {
        fn list(items: &[Box<LeyAst>]) -> String {
            items.iter().map(|i| i.show()).collect::<Vec<_>>().join(" ")
        }
        match &self.v {
            LeyAstVar::Series(items) => format!("series({})", list(items)),
            LeyAstVar::Atom(a) => quoted(a),
            LeyAstVar::Str { kind, v } => {
                format!("str({} {})", quoted(v), quoted(&kind.to_string()))
            }
            LeyAstVar::Comment(c) => format!("comment({})", quoted(c)),
            LeyAstVar::Unary { op, v } => format!("unary({} {})", quoted(op), v.show()),
            LeyAstVar::Operator { op, l, r } => {
                format!("operator({} {} {})", quoted(op), l.show(), r.show())
            }
            LeyAstVar::Paren { kind, contents } => {
                format!("paren({} [{}])", quoted(&kind.to_string()), list(contents))
            }
        }
    }
}
