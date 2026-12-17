//! Fixes for querying C-CDA documents: each test holds the value XPath 1.0 gives, which simdxml
//! 0.2.1 got wrong. Expected values agree with libxml2 and pugixml.

use simdxml::xpath::{node_string_value, StandaloneResult, XPathResult};

/// Evaluate `xpath` on `xml` the way a caller sees it: a node-set as its nodes' string-values,
/// anything else as its one value.
fn values(xml: &str, xpath: &str) -> Result<Vec<String>, String> {
    let mut index = simdxml::parse(xml.as_bytes()).map_err(|e| e.to_string())?;
    match index.eval(xpath) {
        Ok(XPathResult::NodeSet(nodes)) => {
            Ok(nodes.iter().map(|n| node_string_value(&index, *n)).collect())
        }
        Ok(XPathResult::String(s)) => Ok(vec![s]),
        Ok(XPathResult::Number(n)) => Ok(vec![n.to_string()]),
        Ok(XPathResult::Boolean(b)) => Ok(vec![b.to_string()]),
        // Not a location path: the expression evaluator.
        Err(path_error) => match index.eval_expr(xpath) {
            Ok(StandaloneResult::String(s)) => Ok(vec![s]),
            Ok(StandaloneResult::Number(n)) => Ok(vec![n.to_string()]),
            Ok(StandaloneResult::Boolean(b)) => Ok(vec![b.to_string()]),
            Err(e) => Err(format!("{path_error} / {e}")),
        },
    }
}

fn one(xml: &str, xpath: &str) -> String {
    let v = values(xml, xpath).unwrap_or_else(|e| panic!("{xpath}: {e}"));
    assert_eq!(v.len(), 1, "{xpath}: {v:?}");
    v.into_iter().next().unwrap()
}

// --- Entity and character references in attribute values are decoded wherever XPath reads them.

const AMP: &str = r#"<r><v displayName="Rash &amp; hives" note="a&#10;b&#9;c &quot;q&quot; &lt;x&gt;"/></r>"#;

#[test]
fn attribute_value_is_decoded_in_results() {
    assert_eq!(values(AMP, "/r/v/@displayName").unwrap(), ["Rash & hives"]);
    assert_eq!(one(AMP, "string(/r/v/@note)"), "a\nb\tc \"q\" <x>");
}

#[test]
fn attribute_value_is_decoded_in_predicates() {
    // the fused descendant scan, the per-step predicate, and the expression evaluator
    assert_eq!(one(AMP, "count(//v[@displayName='Rash & hives'])"), "1");
    assert_eq!(one(AMP, "count(/r/v[@displayName='Rash & hives'])"), "1");
    assert_eq!(one(AMP, "count(//v[contains(@displayName, '& h')])"), "1");
    assert_eq!(one(AMP, "/r/v/@displayName = 'Rash & hives'"), "true");
}

#[test]
fn attribute_value_accessor_borrows_when_nothing_to_decode() {
    let index = simdxml::parse(br#"<r a="plain" b="x &amp; y"/>"#).unwrap();
    assert!(matches!(index.attribute_value(0, "a"), Some(std::borrow::Cow::Borrowed("plain"))));
    assert_eq!(index.attribute_value(0, "b").as_deref(), Some("x & y"));
    assert_eq!(index.attribute_value(0, "c"), None);
}

// --- A filter expression may be followed by a path, and may be a function's argument.

const CODES: &str = r#"<r><e><c code="1"/></e><e><c code="2"/><c code="3"/></e></r>"#;

#[test]
fn filter_then_path() {
    assert_eq!(values(CODES, "(//c)[3]/@code").unwrap(), ["3"]);
    assert_eq!(values(CODES, "(//e)[2]/c/@code").unwrap(), ["2", "3"]);
    assert_eq!(values(CODES, "(//e)[last()]//c[1]/@code").unwrap(), ["2"]);
    // differs from //c[1], the first c of each parent
    assert_eq!(values(CODES, "//c[1]/@code").unwrap(), ["1", "2"]);
}

#[test]
fn filter_as_function_argument() {
    assert_eq!(one(CODES, "count((//e)[2]/c)"), "2");
    assert_eq!(one(CODES, "string((//c)[2]/@code)"), "2");
    assert_eq!(one(CODES, "name((//@*)[1])"), "code");
}

#[test]
fn filter_forms_that_already_worked() {
    assert_eq!(values(CODES, "(//c)[2]").unwrap().len(), 1);
    assert_eq!(values(CODES, "(//e)/c/@code").unwrap(), ["1", "2", "3"]);
}

// --- A call to a function XPath 1.0 does not define is an error when the expression is parsed.

#[test]
fn unknown_function_is_an_error() {
    for xpath in [
        "foo(//a)",
        "//a[contain(., 'x')]",   // in a predicate: never evaluated on an empty document
        "count(//a) + nope()",
        "(//a)[frist()]",
    ] {
        let err = values("<r/>", xpath).expect_err(xpath);
        assert!(err.contains("Unknown function"), "{xpath}: {err}");
    }
}

#[test]
fn every_core_function_still_parses() {
    let xml = r#"<r xml:lang="en"><a id="i">1</a><a>2</a></r>"#;
    for xpath in [
        "last()", "position()", "count(//a)", "id('i')", "local-name(/*)", "namespace-uri(/*)",
        "name(/*)", "string(//a)", "concat('a','b')", "starts-with('ab','a')", "contains('ab','b')",
        "substring-before('a-b','-')", "substring-after('a-b','-')", "substring('abc',2)",
        "string-length('ab')", "normalize-space(' a ')", "translate('ab','a','A')", "boolean(1)",
        "not(0)", "true()", "false()", "lang('en')", "number('1')", "sum(//a)", "floor(1.5)",
        "ceiling(1.5)", "round(1.5)",
    ] {
        values(xml, xpath).unwrap_or_else(|e| panic!("{xpath}: {e}"));
    }
}

// --- sum() converts each value with number(): one that is not a number makes the sum NaN.

#[test]
fn sum_of_a_non_number_is_nan() {
    assert_eq!(one("<r><n>1</n><n>2.5</n></r>", "sum(//n)"), "3.5");
    assert_eq!(one("<r><n>1</n><n>x</n></r>", "sum(//n)"), "NaN");
    assert_eq!(one(r#"<r><q value="1"/><q value="1-2"/></r>"#, "sum(//q/@value)"), "NaN");
}

// --- contains() and starts-with() see text with its references decoded, on both sides of the
// batch threshold (8 candidates).

#[test]
fn contains_and_starts_with_decode_text() {
    for n in [1, 3, 20] {
        let xml = format!("<r>{}</r>", "<a>A &amp; B</a><a>other</a>".repeat(n));
        let want = n.to_string();
        assert_eq!(one(&xml, "count(//a[contains(., 'A & B')])"), want, "n={n}");
        assert_eq!(one(&xml, "count(//a[starts-with(., 'A &')])"), want, "n={n}");
        assert_eq!(one(&xml, "count(//a[contains(., '&amp;')])"), "0", "n={n}");
    }
}
