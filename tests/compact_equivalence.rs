//! Differential test: `leytree` and `leytree::compact` must agree, tree for tree and error for
//! error, on random token soup. No dev-dependency — a xorshift and a fragment table is enough.

const FRAGS: &[&str] = &[
    "a", "b", "_x", "2", "2.5", "1_0", "é", " ", "\n", "\t", ",", "(", ")", "[", "]", "{", "}",
    "+", "-", "*", "/", ".", ":", "=", "<=", "==", "->", "@", "!", "&&", "~", ";", "\\", "$",
    "\"s\"", "\"a\\nb\"", "\"", "'q'", "`t`", "\"\\", "# c\n", "#", "#{x}", "#( a #( b ) c )",
    "#{", "if", "else", "struct", "§", "\"\n z\n\"",
];

fn soup(seed: &mut u64, n: usize) -> String {
    let mut s = String::new();
    for _ in 0..n {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        s.push_str(FRAGS[(*seed >> 11) as usize % FRAGS.len()]);
    }
    s
}

/// One string for the whole outcome, so a tree and an error list are compared the same way.
/// The config is built once: `compact` bakes the operator table into a regex, and rebuilding it
/// per parse dominates everything else.
macro_rules! runner {
    ($m:path) => {{
        use $m as m;
        let cfg = m::Config::default().with_rules(vec![
            m::Rule::prefix(0, "if $c $t else $e"),
            m::Rule::prefix(1, "struct $n { $f* }"),
            m::Rule::postfix(2, "( $a* )"),
        ]);
        move |src: &str| match m::parse(src, &cfg, &mut m::LeyAstBuilder) {
            Ok(n) => n.show(),
            Err(e) => e.iter().map(|e| e.to_string()).collect::<Vec<_>>().join("\n"),
        }
    }};
}

#[test]
fn the_two_implementations_agree() {
    let (old, new) = (runner!(leytree), runner!(leytree::compact));
    let mut seed = 0x2545F4914F6CDD1Du64;
    for i in 0..50_000 {
        let src = soup(&mut seed, i % 9);
        assert_eq!(old(&src), new(&src), "\n--- disagreed on {src:?}");
    }
}
