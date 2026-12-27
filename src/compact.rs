//! A compact re-implementation of the parser in `lib.rs`: same public surface, same tests.
//!
//! Two changes carry most of the size difference. The scanner is one alternation regex — built
//! from the operator table, so the table stays closed and the longest-operator split falls out of
//! leftmost-first alternation — plus a hand loop for the two things regexes can't do (nesting
//! block comments, unescaping). And the enforester drops the parallel `Sp`/`RuleTrigger`/`Bp`
//! types: a node travels as `(Span, N)`, a trigger is just "does this rule's first element match
//! the item under the cursor", and binding powers are a `(u16, u16)` pair.

#![allow(clippy::vec_box)]

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use regex::Regex;

// --- spans and errors ------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span { pub from: usize, pub to: usize }

impl Span {
    pub fn new(from: usize, to: usize) -> Self { Span { from, to } }
    fn to_(self, o: Span) -> Span { Span::new(self.from, o.to) }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeyError { pub span: Span, pub message: String }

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

// --- the operator table ----------------------------------------------------

/// The characters an operator may be made of. `#` is reserved for comments, `,` for the
/// interrupter, and the quote and bracket characters are taken.
pub const DEFAULT_OPERATOR_CHARS: &str = "!$%&*+-./:;<=>?@\\^|~";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assoc { Left, Right }

/// Infix carries `(left, right)` binding powers; left-associative means it binds more tightly on
/// the right, so a following operator of equal precedence loses the fight for the operand.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fixity { pub infix: Option<(u16, u16)>, pub prefix: Option<u16> }

#[derive(Debug, Clone)]
pub struct OperatorTable { ops: HashMap<String, Fixity>, lexer: OnceLock<Regex> }

impl OperatorTable {
    pub fn new() -> Self { OperatorTable { ops: HashMap::new(), lexer: OnceLock::new() } }

    /// Register infix operators at `level`. Higher levels bind more tightly.
    pub fn infix(mut self, level: u16, assoc: Assoc, ops: &[&str]) -> Self {
        let bp = match assoc {
            Assoc::Left => (level * 2 + 1, level * 2 + 2),
            Assoc::Right => (level * 2 + 2, level * 2 + 1),
        };
        for o in ops { self.entry(o).infix = Some(bp) }
        self
    }

    /// Register prefix (unary) operators at `level`.
    pub fn prefix(mut self, level: u16, ops: &[&str]) -> Self {
        for o in ops { self.entry(o).prefix = Some(level * 2 + 1) }
        self
    }

    fn entry(&mut self, op: &str) -> &mut Fixity {
        assert!(
            !op.is_empty() && op.chars().all(|c| DEFAULT_OPERATOR_CHARS.contains(c)),
            "{op:?} has a character that is not an operator character, so it could never be scanned"
        );
        self.lexer.take(); // the table is baked into the lexer, so it has to be rebuilt
        self.ops.entry(op.to_string()).or_default()
    }

    pub fn fixity(&self, op: &str) -> Fixity { self.ops.get(op).copied().unwrap_or_default() }

    /// One alternation over every token shape. Alternatives are tried in order, so `2.5` beats
    /// the `.` operator, and the operator list is sorted longest-first to get the greedy split
    /// the table's closedness depends on. Anything left over falls through to a diagnostic.
    fn lexer(&self) -> &Regex {
        self.lexer.get_or_init(|| {
            let mut ops: Vec<&str> = self.ops.keys().map(String::as_str).collect();
            ops.sort_by_key(|o| (Reverse(o.len()), *o));
            let alt = match ops.is_empty() {
                true => r"[^\s\S]".to_string(), // an empty alternative would match everywhere
                false => ops.iter().map(|o| regex::escape(o)).collect::<Vec<_>>().join("|"),
            };
            Regex::new(&format!(
                "{}(?P<op>{})|(?P<badop>[{}])|(?P<bad>.)",
                [
                    r"(?s)(?P<ws>\s+)",
                    r"|\#(?P<block>[(\[{])",
                    r"|\#(?P<line>[^\n]*)",
                    r#"|(?P<str>"(?:\\.|[^"\\])*\\?"?|'(?:\\.|[^'\\])*\\?'?|`(?:\\.|[^`\\])*\\?`?)"#,
                    r"|(?P<open>[(\[{])|(?P<close>[)\]}])|(?P<comma>,)",
                    // `\w` is not `char::is_alphanumeric`, so the class is spelled out.
                    // `2.5` is one atom, but `a.b` is a `.` operator.
                    r"|(?P<num>[0-9](?:\.[0-9]|[\p{Alphabetic}\p{N}_])*)",
                    r"|(?P<atom>[\p{Alphabetic}\p{N}_]+)|",
                ]
                .concat(),
                alt,
                regex::escape(DEFAULT_OPERATOR_CHARS),
            ))
            .expect("the lexer pattern is well formed")
        })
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

// --- rules -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pat {
    /// A literal atom (`else`) or operator (`=`).
    Atom(String),
    Op(String),
    /// `$x`, one series element; `$x*`, a sequence running to the end of its scope or to the
    /// literal that follows it.
    One,
    Seq,
    /// `{` … `}` — destructure a group of this kind.
    Open(char),
    Close,
    /// `@eos`, end of the enclosing group or a comma; `!`, past here failure is reported rather
    /// than falling through to the next rule.
    Eos,
    Cut,
}

/// Pattern elements are whitespace separated: `struct $n { $f* }`.
fn parse_pattern(p: &str) -> Vec<Pat> {
    p.split_whitespace()
        .map(|t| match t {
            "@eos" => Pat::Eos,
            "!" => Pat::Cut,
            "(" | "[" | "{" => Pat::Open(t.chars().next().unwrap()),
            ")" | "]" | "}" => Pat::Close,
            _ if t.starts_with('$') => if t.ends_with('*') { Pat::Seq } else { Pat::One },
            _ if t.starts_with(|c: char| c.is_alphanumeric() || c == '_') => Pat::Atom(t.into()),
            _ => Pat::Op(t.into()),
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct Rule { pub id: u16, post: bool, pat: Vec<Pat> }

impl Rule {
    /// A rule that fires at operand position, keyed on its first element.
    pub fn prefix(id: u16, pattern: &str) -> Rule { Rule::make(id, false, pattern) }

    /// A rule that fires with an expression already parsed to its left. That expression becomes
    /// capture 0.
    pub fn postfix(id: u16, pattern: &str) -> Rule { Rule::make(id, true, pattern) }

    fn make(id: u16, post: bool, pattern: &str) -> Rule {
        let pat = parse_pattern(pattern);
        assert!(
            matches!(pat.first(), Some(Pat::Open(_)))
                || (!post && matches!(pat.first(), Some(Pat::Atom(_)))),
            "a {} rule must start with {}: {pattern:?}",
            if post { "postfix" } else { "prefix" },
            if post { "a group" } else { "a literal atom or a group" },
        );
        // Two adjacent sequence captures have no determinate split.
        assert!(
            !pat.windows(2).any(|w| w == [Pat::Seq, Pat::Seq]),
            "two adjacent sequence captures are ambiguous: {pattern:?}"
        );
        Rule { id, post, pat }
    }

    /// The trigger, computed rather than stored: does this rule's first element match the item
    /// under the cursor, in the position (operand, or with an expression to the left) we're in?
    fn fires(&self, post: bool, it: &Item) -> bool {
        post == self.post
            && match (&self.pat[0], it) {
                (Pat::Atom(a), Item::Atom(t, _)) => a == t,
                (Pat::Open(k), Item::Group(g, ..)) => k == g,
                _ => false,
            }
    }
}

// --- captures and the builder ----------------------------------------------

enum Cap<N> { One(N), Seq(Vec<N>) }

/// A rule's captures, in pattern order. For a postfix rule, capture 0 is the expression that was
/// to its left.
pub struct Caps<N> { slots: Vec<Cap<N>> }

impl<N> Caps<N> {
    pub fn len(&self) -> usize { self.slots.len() }
    pub fn is_empty(&self) -> bool { self.slots.is_empty() }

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
    fn operator(&mut self, op: &str, l: Self::Node, r: Self::Node, span: Span)
    -> Result<Self::Node, LeyError>;
    fn paren(&mut self, kind: char, contents: Vec<Self::Node>, span: Span)
    -> Result<Self::Node, LeyError>;
    fn series(&mut self, contents: Vec<Self::Node>, span: Span) -> Result<Self::Node, LeyError>;
    fn rule(&mut self, id: u16, caps: Caps<Self::Node>, span: Span) -> Result<Self::Node, LeyError> {
        let _ = caps;
        Err(LeyError::new(span, format!("no handler for rule {id}")))
    }
}

// --- config and entry points -----------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Config { pub operators: OperatorTable, pub rules: Vec<Rule> }

impl Config {
    pub fn with_rules(mut self, rules: Vec<Rule>) -> Self { self.rules = rules; self }
}

pub fn parse<B: Builder>(src: &str, cfg: &Config, b: &mut B) -> Result<B::Node, Vec<LeyError>> {
    let mut errors = Vec::new();
    let root = scan(src, &cfg.operators, &mut errors);
    let Item::Group(_, items, comments, span) = &root else { unreachable!() };
    let mut ctx = Ctx { cfg, b, errors: &mut errors };
    let node = ctx
        .contents(items, comments)
        .map(|c| ctx.b.series(c.into_iter().map(|(_, n)| n).collect(), *span));
    match node {
        Some(Ok(n)) if errors.is_empty() => Ok(n),
        Some(Err(e)) => { errors.push(e); Err(errors) }
        _ => Err(errors),
    }
}

/// Parse to the built-in [`LeyAst`], with no match rules.
pub fn parse_default(src: &str) -> Result<Box<LeyAst>, Vec<LeyError>> {
    parse(src, &Config::default(), &mut LeyAstBuilder)
}

// --- scanning --------------------------------------------------------------

/// The output of scanning. Contents of a group are unparsed; `comments` are the comments found
/// directly at that level, lifted out so they can't interfere with rule matching and merged back
/// into the enforested output by span.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Atom(String, Span),
    Op(String, Span),
    Str(char, String, Span),
    /// `,`. A hard interrupter. Never reaches the output.
    Comma(Span),
    Group(char, Vec<Item>, Vec<(Span, String)>, Span),
}

impl Item {
    pub fn span(&self) -> Span {
        match self {
            Item::Atom(_, s) | Item::Op(_, s) | Item::Str(_, _, s) | Item::Comma(s)
            | Item::Group(_, _, _, s) => *s,
        }
    }
}

struct Frame { kind: char, at: usize, items: Vec<Item>, comments: Vec<(Span, String)> }

fn closer_of(open: char) -> char {
    match open { '(' => ')', '[' => ']', _ => '}' }
}

/// Unescape a string token, and say whether it was closed. Strings run over lines; a newline
/// immediately after the opening quote is dropped, so a block of text can start on its own line.
fn unquote(tok: &str, q: char) -> (String, bool) {
    let body = &tok[q.len_utf8()..];
    let body = body.strip_prefix('\r').unwrap_or(body);
    let mut cs = body.strip_prefix('\n').unwrap_or(body).chars();
    let (mut v, mut closed) = (String::new(), false);
    while let Some(c) = cs.next() {
        if c == q {
            closed = true;
            break;
        }
        if c != '\\' {
            v.push(c);
        } else if let Some(e) = cs.next() {
            v.push(match e { 'n' => '\n', 't' => '\t', 'r' => '\r', '0' => '\0', o => o });
        }
    }
    (v, closed)
}

/// Text to a tree of items. The operator table is consulted only for which sequences are
/// operators, never for their precedences.
pub fn scan(src: &str, t: &OperatorTable, errors: &mut Vec<LeyError>) -> Item {
    let lexer = t.lexer();
    let mut st = vec![Frame { kind: '\0', at: 0, items: vec![], comments: vec![] }];
    macro_rules! top { () => { st.last_mut().unwrap() } }
    let mut i = 0;
    while i < src.len() {
        let m = lexer.captures_at(src, i).expect("the alternation ends in a catch-all");
        let (from, mut to) = { let w = m.get(0).unwrap(); (w.start(), w.end()) };
        let g = |n: &str| m.name(n).map(|x| x.as_str());
        let span = |to| Span::new(from, to);
        if g("ws").is_some() {
        } else if let Some(open) = g("block") {
            // `#{ nesting block }` (any bracket may be used). Nesting is the one thing the
            // alternation can't express, so the depth count is by hand.
            let (open, start) = (open.chars().next().unwrap(), to);
            let (close, mut depth, mut end) = (closer_of(open), 1usize, to);
            for (p, c) in src[start..].char_indices() {
                (to, end) = (start + p + c.len_utf8(), start + p);
                if c == open { depth += 1 } else if c == close && { depth -= 1; depth == 0 } { break }
            }
            if depth != 0 {
                end = to;
                errors.push(LeyError::new(span(to), "unterminated block comment"));
            }
            top!().comments.push((span(to), src[start..end].to_string()));
        } else if let Some(c) = g("line") {
            top!().comments.push((span(to), c.trim_start().to_string()));
        } else if let Some(s) = g("str") {
            let q = s.chars().next().unwrap();
            let (v, closed) = unquote(s, q);
            if !closed { errors.push(LeyError::new(span(to), format!("unterminated {q} string"))) }
            top!().items.push(Item::Str(q, v, span(to)));
        } else if let Some(o) = g("open") {
            st.push(Frame {
                kind: o.chars().next().unwrap(),
                at: from,
                items: vec![],
                comments: vec![],
            });
        } else if let Some(c) = g("close") {
            let c = c.chars().next().unwrap();
            if st.len() == 1 {
                errors.push(LeyError::new(span(to), format!("'{c}' closes nothing")));
            } else {
                let f = st.pop().unwrap();
                if closer_of(f.kind) != c {
                    let msg = format!("'{c}' doesn't close the '{}' at {}", f.kind, f.at);
                    errors.push(LeyError::new(span(to), msg));
                }
                top!().items.push(Item::Group(f.kind, f.items, f.comments, Span::new(f.at, to)));
            }
        } else if g("comma").is_some() {
            top!().items.push(Item::Comma(span(to)));
        } else if let Some(a) = g("num").or(g("atom")) {
            top!().items.push(Item::Atom(a.to_string(), span(to)));
        } else if let Some(o) = g("op") {
            top!().items.push(Item::Op(o.to_string(), span(to)));
        } else if let Some(o) = g("badop") {
            errors.push(LeyError::new(span(to), format!("{o:?} is not a registered operator")));
        } else {
            let c = src[from..to].chars().next().unwrap();
            errors.push(LeyError::new(span(to), format!("unexpected character {c:?}")));
        }
        i = to;
    }
    while st.len() > 1 {
        let f = st.pop().unwrap();
        let (at, end) = (f.at, src.len());
        errors.push(LeyError::new(Span::new(at, end), format!("'{}' is never closed", f.kind)));
        top!().items.push(Item::Group(f.kind, f.items, f.comments, Span::new(at, end)));
    }
    let r = st.pop().unwrap();
    Item::Group('\0', r.items, r.comments, Span::new(0, src.len()))
}

// --- enforestation ---------------------------------------------------------

/// The builder's nodes are opaque to us, so spans travel alongside them.
type Sp<N> = (Span, N);

struct Cur<'a> { items: &'a [Item], i: usize }

impl<'a> Cur<'a> {
    fn at(&self) -> Option<&'a Item> { self.items.get(self.i) }
    /// End of the enclosing group, or a comma. Both end a scope.
    fn eos(&self) -> bool { matches!(self.at(), None | Some(Item::Comma(_))) }
    /// Whether the next item is the literal this pattern element asks for. Only literals can
    /// bound a sequence; anything else leaves it running to the end of the scope.
    fn lit(&self, p: &Pat) -> bool {
        matches!(
            (p, self.at()),
            (Pat::Atom(a), Some(Item::Atom(t, _))) | (Pat::Op(a), Some(Item::Op(t, _))) if a == t
        )
    }
}

struct Ctx<'a, B: Builder> { cfg: &'a Config, b: &'a mut B, errors: &'a mut Vec<LeyError> }

impl<B: Builder> Ctx<'_, B> {
    fn ok(&mut self, r: Result<B::Node, LeyError>) -> Option<B::Node> {
        r.map_err(|e| self.errors.push(e)).ok()
    }

    /// Enforest a group's items into its contents, putting the comments back by span.
    fn contents(&mut self, items: &[Item], comments: &[(Span, String)]) -> Option<Vec<Sp<B::Node>>> {
        let mut out = self.series(&mut Cur { items, i: 0 })?;
        for (s, v) in comments {
            let n = self.b.comment(v, *s);
            out.push((*s, self.ok(n)?));
        }
        out.sort_by_key(|(s, _)| s.from);
        Some(out)
    }

    /// The series: expressions until the items run out, commas skipped.
    fn series(&mut self, c: &mut Cur) -> Option<Vec<Sp<B::Node>>> {
        let mut out = Vec::new();
        loop {
            while matches!(c.at(), Some(Item::Comma(_))) { c.i += 1 }
            let before = c.i;
            if c.at().is_none() { return Some(out) }
            out.push(self.expr(c, 0)?);
            // Nothing consumed; bail rather than spin.
            if c.i == before { return Some(out) }
        }
    }

    fn expr(&mut self, c: &mut Cur, min_bp: u16) -> Option<Sp<B::Node>> {
        let mut lhs = self.operand(c)?;
        // Anything but an infix operator or a postfix rule here means juxtaposition, which ends
        // this expression and begins the next one in the series. That includes a prefix-only
        // operator, which is what makes `@a @b` two elements, not one.
        loop {
            match c.at() {
                Some(Item::Op(text, s)) => {
                    let (op, op_span) = (text.clone(), *s);
                    let Some((left, right)) = self.cfg.operators.fixity(&op).infix else { break };
                    if left <= min_bp { break }
                    c.i += 1;
                    let Some(r) = self.expr(c, right) else {
                        let msg = format!("'{op}' is missing its right operand");
                        self.errors.push(LeyError::new(op_span, msg));
                        break;
                    };
                    let span = lhs.0.to_(r.0);
                    let n = self.b.operator(&op, lhs.1, r.1, span);
                    lhs = (span, self.ok(n)?);
                }
                // Postfix rules bind tighter than every operator, so no binding power is consulted
                // here — this is what makes `a + f(x)` call `f`, not `a + f`.
                Some(Item::Group(..)) => match self.rules(c, Some(lhs)) {
                    Ok(n) => lhs = n?,
                    Err(back) => {
                        lhs = back.expect("a postfix trigger always lends its lhs back");
                        break;
                    }
                },
                _ => break,
            }
        }
        Some(lhs)
    }

    /// Operand position. Rules get first refusal, before the item is treated as a value.
    fn operand(&mut self, c: &mut Cur) -> Option<Sp<B::Node>> {
        match c.at()? {
            Item::Comma(_) => None,
            Item::Str(kind, v, s) => {
                let (kind, v, span) = (*kind, v.clone(), *s);
                c.i += 1;
                let n = self.b.str(kind, &v, span);
                Some((span, self.ok(n)?))
            }
            Item::Op(text, s) => {
                let (op, span) = (text.clone(), *s);
                c.i += 1;
                let Some(bp) = self.cfg.operators.fixity(&op).prefix else {
                    self.errors.push(LeyError::new(span, format!("'{op}' is not a prefix operator")));
                    return None;
                };
                let v = self.expr(c, bp)?;
                let span = span.to_(v.0);
                let n = self.b.unary(&op, v.1, span);
                Some((span, self.ok(n)?))
            }
            // Every rule keyed on this atom failed, so it degrades to a plain atom.
            Item::Atom(text, s) => {
                let (text, span) = (text.clone(), *s);
                match self.rules(c, None) {
                    Ok(n) => n,
                    Err(_) => {
                        c.i += 1;
                        let n = self.b.atom(&text, span);
                        Some((span, self.ok(n)?))
                    }
                }
            }
            Item::Group(..) => match self.rules(c, None) {
                Ok(n) => n,
                Err(_) => {
                    let Some(Item::Group(kind, items, comments, s)) = c.at() else { unreachable!() };
                    let (kind, span) = (*kind, *s);
                    c.i += 1;
                    let contents = self.contents(items, comments)?;
                    let n = self.b.paren(kind, contents.into_iter().map(|(_, n)| n).collect(), span);
                    Some((span, self.ok(n)?))
                }
            },
        }
    }

    /// Try every rule triggered by the item under the cursor, in table order. `Ok(_)` means one
    /// matched (possibly failing to build); `Err(lhs)` means none did, and gives the caller back
    /// the left-hand side it lent us.
    #[allow(clippy::type_complexity)]
    fn rules(
        &mut self,
        c: &mut Cur,
        mut lhs: Option<Sp<B::Node>>,
    ) -> Result<Option<Sp<B::Node>>, Option<Sp<B::Node>>> {
        // An independent handle on the config, so borrowing a rule doesn't borrow `self`.
        let (cfg, post, start) = (self.cfg, lhs.is_some(), c.i);
        let Some(here) = c.at() else { return Err(lhs) };
        if !cfg.rules.iter().any(|r| r.fires(post, here)) { return Err(lhs) }
        let here_span = here.span();

        for rule in cfg.rules.iter().filter(|r| r.fires(post, here)) {
            c.i = start;
            // A postfix rule's capture 0 is the expression to its left, so it is spent on the
            // first rule that matches. Rules that fail can't have consumed it.
            let lhs_span = lhs.as_ref().map(|(s, _)| *s);
            let mut caps: Vec<Cap<B::Node>> = lhs.take().map(|(_, n)| Cap::One(n)).into_iter().collect();
            let mut cut = false;
            if self.run_pat(c, &rule.pat, &mut caps, &mut cut) {
                let from = lhs_span.unwrap_or(here_span).from;
                let to = c.items.get(c.i.saturating_sub(1)).map_or(from, |i| i.span().to);
                let span = Span::new(from, to.max(from));
                let n = self.b.rule(rule.id, Caps { slots: caps }, span);
                return Ok(self.ok(n).map(|n| (span, n)));
            }
            // Failed. Put the borrowed left-hand side back for the next rule.
            if let Some(span) = lhs_span
                && !caps.is_empty()
                && let Cap::One(n) = caps.remove(0)
            {
                lhs = Some((span, n));
            }
            if cut {
                let span = c.at().map_or(here_span, |i| i.span());
                self.errors.push(LeyError::new(span, "unexpected, after committing to this form"));
                return Ok(None);
            }
        }
        c.i = start;
        Err(lhs)
    }

    fn run_pat<'i>(
        &mut self,
        c: &mut Cur<'i>,
        pat: &[Pat],
        caps: &mut Vec<Cap<B::Node>>,
        cut: &mut bool,
    ) -> bool {
        let mut k = 0;
        while k < pat.len() {
            match &pat[k] {
                Pat::Cut => *cut = true,
                Pat::Eos => if !c.eos() { return false },
                Pat::Atom(_) | Pat::Op(_) => {
                    if !c.lit(&pat[k]) { return false }
                    c.i += 1;
                }
                Pat::One | Pat::Seq => {
                    // A capture followed by a literal operator stops before it; otherwise
                    // juxtaposition is the only bound.
                    let stop = pat.get(k + 1);
                    let min_bp = match stop {
                        Some(Pat::Op(o)) => self.cfg.operators.fixity(o).infix.map_or(0, |b| b.0),
                        _ => 0,
                    };
                    let one = pat[k] == Pat::One;
                    // A capture won't consume an atom that appears as a literal later in this
                    // pattern, so `else` is a reserved word inside the `if` rule and nowhere else.
                    if one
                        && let Some(Item::Atom(t, _)) = c.at()
                        && pat[k + 1..].iter().any(|p| matches!(p, Pat::Atom(a) if a == t))
                    {
                        return false;
                    }
                    let mut v = Vec::new();
                    loop {
                        if !one {
                            // A sequence runs to the end of its scope, or to the literal that
                            // follows it, and commas between its elements are skipped.
                            while matches!(c.at(), Some(Item::Comma(_))) { c.i += 1 }
                            if c.at().is_none() || stop.is_some_and(|p| c.lit(p)) { break }
                        }
                        let (before, errs) = (c.i, self.errors.len());
                        match self.expr(c, min_bp) {
                            Some(e) => v.push(e.1),
                            None => { self.errors.truncate(errs); return false }
                        }
                        if one || c.i == before { break }
                    }
                    caps.push(if one { Cap::One(v.pop().unwrap()) } else { Cap::Seq(v) });
                }
                Pat::Open(kind) => {
                    let close = matching_close(pat, k);
                    // Comments inside a destructured group are dropped: the rule decides the
                    // shape here, and there is no series for them to sit in.
                    let Some(Item::Group(gk, items, _, _)) = c.at() else { return false };
                    if gk != kind { return false }
                    let mut inner = Cur { items, i: 0 };
                    if !self.run_pat(&mut inner, &pat[k + 1..close], caps, cut) { return false }
                    if inner.at().is_some() { return false }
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
    pat.iter()
        .enumerate()
        .skip(open)
        .find_map(|(i, p)| {
            match p {
                Pat::Open(_) => depth += 1,
                Pat::Close => depth -= 1,
                _ => {}
            }
            (depth == 0 && matches!(p, Pat::Close)).then_some(i)
        })
        .expect("unbalanced group in pattern")
}

// --- the built-in tree -----------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct LeyAst { pub v: LeyAstVar, pub span: Span }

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

/// `Box::new(LeyAst { … })`, with the span filled in.
macro_rules! ast {
    ($span:expr, $v:expr) => { Ok(Box::new(LeyAst { v: $v, span: $span })) };
}

impl Builder for LeyAstBuilder {
    type Node = Box<LeyAst>;
    fn atom(&mut self, s: &str, span: Span) -> Result<Self::Node, LeyError> {
        ast!(span, LeyAstVar::Atom(s.to_string()))
    }
    fn str(&mut self, kind: char, v: &str, span: Span) -> Result<Self::Node, LeyError> {
        ast!(span, LeyAstVar::Str { kind, v: v.to_string() })
    }
    fn comment(&mut self, v: &str, span: Span) -> Result<Self::Node, LeyError> {
        ast!(span, LeyAstVar::Comment(v.to_string()))
    }
    fn unary(&mut self, op: &str, v: Self::Node, span: Span) -> Result<Self::Node, LeyError> {
        ast!(span, LeyAstVar::Unary { op: op.to_string(), v })
    }
    fn operator(&mut self, op: &str, l: Self::Node, r: Self::Node, span: Span)
    -> Result<Self::Node, LeyError> {
        ast!(span, LeyAstVar::Operator { op: op.to_string(), l, r })
    }
    fn paren(&mut self, kind: char, contents: Vec<Self::Node>, span: Span)
    -> Result<Self::Node, LeyError> {
        ast!(span, LeyAstVar::Paren { kind, contents })
    }
    fn series(&mut self, contents: Vec<Self::Node>, span: Span) -> Result<Self::Node, LeyError> {
        ast!(span, LeyAstVar::Series(contents))
    }
}

pub fn quoted(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\n' | '\t' | '\r' | '\'' | '\\' => {
                out.push('\\');
                out.push(match c { '\n' => 'n', '\t' => 't', '\r' => 'r', c => c });
            }
            c => out.push(c),
        }
    }
    out + "'"
}

impl LeyAst {
    /// The compact notation used in the readme and tests.
    pub fn show(&self) -> String {
        let list = |items: &[Box<LeyAst>]| {
            items.iter().map(|i| i.show()).collect::<Vec<_>>().join(" ")
        };
        let q = |c: &char| quoted(&c.to_string());
        match &self.v {
            LeyAstVar::Series(items) => format!("series({})", list(items)),
            LeyAstVar::Atom(a) => quoted(a),
            LeyAstVar::Str { kind, v } => format!("str({} {})", quoted(v), q(kind)),
            LeyAstVar::Comment(c) => format!("comment({})", quoted(c)),
            LeyAstVar::Unary { op, v } => format!("unary({} {})", quoted(op), v.show()),
            LeyAstVar::Operator { op, l, r } => {
                format!("operator({} {} {})", quoted(op), l.show(), r.show())
            }
            LeyAstVar::Paren { kind, contents } => {
                format!("paren({} [{}])", q(kind), list(contents))
            }
        }
    }
}
