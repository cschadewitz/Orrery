//! packages/core/test/template-parser-linear.test.ts.

use std::time::{Duration, Instant};

use orrery_core::template::{check_template, parse_each_tag, scan_tags, template_references};
use orrery_js::regexp;
use pretty_assertions::assert_eq;

struct Seeded(u32);

impl Seeded {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 as usize * limit) >> 32
    }

    fn text(&mut self, pieces: &[&str], max: usize) -> String {
        let n = self.below(max);
        (0..n).map(|_| pieces[self.below(pieces.len())]).collect()
    }
}

#[test]
fn the_tag_scanner_matches_the_old_tag_regex_on_random_input() {
    let mut rand = Seeded(1);
    let pieces = [
        "{{", "}}", "{", "}", "!--", "--", "-", "!", "a", " ", "\n", "{{!--", "--}}", "#each", "/if",
    ];
    for _ in 0..20_000 {
        let src = rand.text(&pieces, 14);
        // The regex the parser used before; the scanner must give the same answers. The text is ASCII,
        // so units and bytes are the same.
        let want: Vec<(usize, usize, String)> = regexp!(r"\{\{(!--[\s\S]*?--|[^}]*)\}\}")
            .match_all(&src)
            .iter()
            .map(|m| (m.index, m.index + m.text().len(), m.get(1).unwrap().to_owned()))
            .collect();
        let got: Vec<_> = scan_tags(&src)
            .map(|tag| (tag.index, tag.end, tag.inner.to_owned()))
            .collect();
        assert_eq!(got, want, "{src:?}");
    }
}

#[test]
fn parses_many_unclosed_comment_openers_in_linear_time() {
    let src = "{{!--".repeat(52_000);
    let start = Instant::now();
    assert_eq!(check_template(&src), None);
    assert!(start.elapsed() < Duration::from_millis(250));
}

#[test]
fn the_each_parser_matches_the_old_each_regex_on_random_input() {
    let mut rand = Seeded(2);
    let pieces = [
        "#each", " ", "  ", "\t", "\n", "as", "a", "b", "x.y", ",", "$", "_", "9", "-",
    ];
    for _ in 0..50_000 {
        let tag = format!("#each{}", rand.text(&pieces, 10));
        let old = regexp!(r"^#each\s+(.+?)\s+as\s+([A-Za-z_$][\w$]*)(?:\s*,\s*([A-Za-z_$][\w$]*))?$");
        let want = old.exec(&tag).map(|m| {
            let group = |n: usize| m.get(n).map(str::to_owned);
            (group(1).unwrap(), group(2).unwrap(), group(3))
        });
        let got = parse_each_tag(&tag).map(|each| (each.src.to_owned(), each.item_var.to_owned(), each.index_var));
        assert_eq!(got, want, "{tag:?}");
    }
}

#[test]
fn the_each_parser_keeps_the_documented_forms() {
    let parse = |tag: &str| {
        let each = parse_each_tag(tag).unwrap();
        (each.src.to_owned(), each.item_var.to_owned(), each.index_var)
    };
    assert_eq!(
        parse("#each workItem.acceptanceCriteria as criterion"),
        ("workItem.acceptanceCriteria".into(), "criterion".into(), None)
    );
    assert_eq!(
        parse("#each items as item, i"),
        ("items".into(), "item".into(), Some("i".into()))
    );
    assert_eq!(parse("#each a as b as c"), ("a as b".into(), "c".into(), None));
}

#[test]
fn the_each_parser_rejects_a_long_run_of_spaces_in_linear_time() {
    let spaces = " ".repeat(20_000);
    let start = Instant::now();
    for src in [
        format!("{{{{#each{spaces}x}}}}{{{{/each}}}}"),
        format!("{{{{#each a{spaces}as{spaces}}}}}"),
    ] {
        let error = template_references(&src).unwrap_err();
        assert!(error.message().contains("malformed each"), "{error}");
    }
    assert!(start.elapsed() < Duration::from_millis(250));
}
