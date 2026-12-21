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

/// A path's string-values evaluated three ways: with no index built beyond the parse (as
/// xpath() and eval_expr() run), with the child and close-tag indices, and with the tag-name index
/// too. Asserts that all three agree.
fn every_way(xml: &str, xpath: &str) -> Vec<String> {
    let strings = |index: &simdxml::XmlIndex, nodes: Vec<simdxml::xpath::XPathNode>| -> Vec<String> {
        nodes.iter().map(|n| node_string_value(index, *n)).collect()
    };
    let mut index = simdxml::parse(xml.as_bytes()).unwrap();
    let bare = strings(&index, index.xpath(xpath).unwrap_or_else(|e| panic!("{xpath}: {e}")));
    index.ensure_indices();
    let indexed = strings(&index, index.xpath(xpath).unwrap());
    index.build_name_index();
    let named = strings(&index, index.xpath(xpath).unwrap());
    assert_eq!(bare, indexed, "{xpath}: without indices / with them");
    assert_eq!(indexed, named, "{xpath}: without the name index / with it");
    bare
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

// --- On preceding and preceding-sibling, position 1 is the nearest node; a step's result is in
// document order.

const SIBS: &str = "<r><a/><b/><c/></r>";

#[test]
fn reverse_axis_positions_count_from_the_context_node() {
    assert_eq!(one(SIBS, "name(/r/c/preceding-sibling::*[1])"), "b");
    assert_eq!(one(SIBS, "name(/r/c/preceding-sibling::*[last()])"), "a");
    assert_eq!(one(SIBS, "name(/r/c/preceding::*[1])"), "b");
    assert_eq!(one(SIBS, "name(/r/c/preceding::*[2])"), "a");
    assert_eq!(one("<r><m><x/></m></r>", "name(/r/m/x/ancestor::*[1])"), "m");
    // the same with no index built, where the siblings are found by a scan of the tags
    let xml = r#"<r><a n="1"/><b n="2"/><c n="3"/></r>"#;
    assert_eq!(every_way(xml, "/r/c/preceding-sibling::*[1]/@n"), ["2"]);
    assert_eq!(every_way(xml, "/r/c/preceding-sibling::*[last()]/@n"), ["1"]);
    assert_eq!(every_way(xml, "/r/c/preceding-sibling::*/@n"), ["1", "2"]);
}

#[test]
fn reverse_axis_results_are_in_document_order() {
    let names = |xml: &str, xpath: &str| {
        let mut index = simdxml::parse(xml.as_bytes()).unwrap();
        match index.eval(xpath).unwrap() {
            XPathResult::NodeSet(nodes) => nodes
                .iter()
                .map(|n| match n {
                    simdxml::xpath::XPathNode::Element(i) => index.tag_name(*i).to_string(),
                    other => format!("{other:?}"),
                })
                .collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(names("<r><m><x/></m></r>", "/r/m/x/ancestor::*"), ["r", "m"]);
    assert_eq!(names(SIBS, "/r/c/preceding-sibling::*"), ["a", "b"]);
    assert_eq!(names(SIBS, "/r/c/preceding-sibling::*[position() <= 2]"), ["a", "b"]);
    // a parenthesised node-set is filtered in document order, not the axis's
    assert_eq!(one(SIBS, "name((/r/c/preceding-sibling::*)[1])"), "a");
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

// --- The fused `//name[@attr='v']` scan: only for a plain name test, only for a first predicate.

#[test]
fn attribute_predicate_on_wildcard_and_prefixed_steps() {
    let xml = r#"<r xmlns:h="urn:h"><a code="1"/><b code="2"/><h:c code="1"/></r>"#;
    assert_eq!(one(xml, "count(//*[@code='1'])"), "2"); // matched every element
    assert_eq!(one(xml, "count(//h:c[@code='1'])"), "1");
    assert_eq!(one(xml, "count(//h:c[@code='2'])"), "0");
}

#[test]
fn attribute_predicate_after_a_position() {
    let xml = r#"<r><c code="1"/><c code="2"/></r>"#;
    assert_eq!(one(xml, "count(//c[1][@code='2'])"), "0"); // was //c[@code='2'][1]
    assert_eq!(one(xml, "count(//c[@code='2'][1])"), "1");
    assert_eq!(one(xml, "count(//c[2][@code='2'])"), "1");
}

// --- A prefixed attribute or @* in a predicate is read, not taken as "".

#[test]
fn prefixed_and_wildcard_attributes_in_predicates() {
    let xml = r#"<r xmlns:xsi="urn:xsi"><value xsi:type="CD" code="1"/><value xsi:type="PQ" v="z"/></r>"#;
    assert_eq!(one(xml, "count(//*[@xsi:type='CD'])"), "1");
    assert_eq!(one(xml, "count(//value[@xsi:type='PQ'])"), "1");
    assert_eq!(one(xml, "count(//value[@*='z'])"), "1"); // not only the first attribute
}

// --- A node-set in a comparison matches when any of its nodes does; in and/or, not() and
// boolean() it is true when it is not empty, whatever its text.

const OBS: &str = r#"<r><o><code code="A"/><code code="B"/><value/><statusCode/></o><o><code code="C"/></o></r>"#;

#[test]
fn node_set_comparisons_are_existential() {
    assert_eq!(one(OBS, "count(//o[code/@code='B'])"), "1"); // saw only the first code
    assert_eq!(one(OBS, "count(//o['B'=code/@code])"), "1");
    assert_eq!(one(OBS, "count(//o[.//@code='B'])"), "1");
    assert_eq!(one(OBS, "count(//o[code/@code!='A'])"), "2");
    assert_eq!(one(OBS, "count(//r[o/code/@code='C'])"), "1");
    assert_eq!(one(OBS, "count(//o[(code)[2]/@code='B'])"), "1");
    // a lone attribute against a literal: true only where the attribute exists
    assert_eq!(one(OBS, "count(//code[@code != 'A'])"), "2");
    assert_eq!(one(OBS, "count(//*[@code != 'A'])"), "2");
    assert_eq!(one(OBS, "count(//*['B' = @code])"), "1");
    assert_eq!(one(OBS, "count(//*[@nope != 'x'])"), "0");
}

#[test]
fn empty_elements_count_as_present() {
    assert_eq!(one(OBS, "count(//o[code and value])"), "1");
    assert_eq!(one(OBS, "count(//o[code and value and statusCode])"), "1"); // nested: was 0
    assert_eq!(one(OBS, "count(//o[(code and value) or @x])"), "1");
    assert_eq!(one(OBS, "count(//o[not(value)])"), "1");
}

#[test]
fn unions_and_filters_as_booleans() {
    assert_eq!(one(OBS, "count(//o[(code)[2]])"), "1"); // kept every node
    assert_eq!(one(OBS, "count(//o[code[2] | value])"), "1");
    assert_eq!(one(OBS, "count(//o[not(code | value)])"), "0");
    assert_eq!(one(OBS, "count(//o[boolean(code[1] | statusCode)])"), "2");
}

// --- //name[pred] groups the matches by parent only when a predicate can depend on position;
// either way the answers are XPath 1.0's, in document order.

#[test]
fn descendant_predicates_with_and_without_positions() {
    let xml = r#"<r><o><c a="1"/><c a="2"/></o><o><c a="3"/><c/></o></r>"#;
    // positional: per parent
    assert_eq!(values(xml, "//c[1]/@a").unwrap(), ["1", "3"]);
    assert_eq!(values(xml, "//c[@a][2]/@a").unwrap(), ["2"]);
    assert_eq!(values(xml, "//c[last()]/@a").unwrap(), ["2"]);
    assert_eq!(values(xml, "//c[position()=2]/@a").unwrap(), ["2"]);
    assert_eq!(values(xml, "//c[count(../c)][@a]/@a").unwrap(), ["2"]); // a number: position 2
    // not positional: each node alone
    assert_eq!(values(xml, "//*[@a]/@a").unwrap(), ["1", "2", "3"]);
    assert_eq!(values(xml, "//c[@a != '2']/@a").unwrap(), ["1", "3"]);
    // several context nodes whose scans overlap
    assert_eq!(values(xml, "//*//c[@a]/@a").unwrap(), ["1", "2", "3"]);
}

// --- [@name] tests the tag for the attribute; xmlns declarations are namespace nodes, not attributes.

#[test]
fn attribute_existence_predicates() {
    let xml = r#"<r xmlns:x="urn:x"><a code="1"/><b x:type="T"/><c/><d xmlns="urn:d"/></r>"#;
    assert_eq!(one(xml, "count(//*[@code])"), "1");
    assert_eq!(one(xml, "count(//*[@x:type])"), "1");
    assert_eq!(one(xml, "count(//*[@nope])"), "0");
    assert_eq!(one(xml, "count(//*[@xmlns])"), "0");
    assert_eq!(one(xml, "count(//*[not(@code)])"), "4");
}

// --- Attribute and self steps from ordered context nodes: document order, each node once.

#[test]
fn attribute_and_self_steps_keep_document_order() {
    let xml = r#"<r a="1"><s b="2" c="3"><t d="4"/></s><u e="5"/></r>"#;
    assert_eq!(values(xml, "//@*").unwrap(), ["1", "2", "3", "4", "5"]);
    assert_eq!(values(xml, "//*/@*").unwrap(), ["1", "2", "3", "4", "5"]);
    assert_eq!(values(xml, "(//u | //s)/@*").unwrap(), ["2", "3", "5"]);
    assert_eq!(values(xml, "//*[@*]/self::*/@*").unwrap(), ["1", "2", "3", "4", "5"]);
    assert_eq!(one(xml, "count(//node()/self::*)"), "4");
}

// --- An open tag ends at the first '>' outside quotes; "/>" makes it self-closing.

#[test]
fn tags_with_slashes_and_quotes_in_values() {
    let xml = r#"<r><a href="x/">t</a><b v='>'/><c v="a'b/" w='"'/><d/></r>"#;
    assert_eq!(values(xml, "/r/a").unwrap(), ["t"]);
    assert_eq!(one(xml, "count(/r/*)"), "4");
    assert_eq!(values(xml, "/r/b/@v").unwrap(), [">"]);
    assert_eq!(values(xml, "/r/c/@v").unwrap(), ["a'b/"]);
    assert_eq!(values(xml, "/r/c/@w").unwrap(), ["\""]);
    assert_eq!(values(xml, "name(/r/d/following-sibling::*)").unwrap(), [""]);
}

// --- //@name walks only the elements: the same attributes, in document order, as the long way.

#[test]
fn descendant_attributes() {
    let xml = r#"<?xml version="1.0"?><!-- c --><r a="1" xmlns:x="u"><s b="2">t<s b="3" x:c="4"/></s><?pi d?><u b="5"/></r>"#;
    assert_eq!(one(xml, "count(//@*)"), "5");
    assert_eq!(values(xml, "//@b").unwrap(), ["2", "3", "5"]);
    assert_eq!(values(xml, "//@x:c").unwrap(), ["4"]);
    assert_eq!(values(xml, "//@b[. > 2]").unwrap(), ["3", "5"]);
    assert_eq!(one(xml, "count(//@*)"), one(xml, "count(/descendant-or-self::node()/attribute::*)"));
    // From element context nodes, nested ones included: each attribute once.
    assert_eq!(values(xml, "//s//@b").unwrap(), ["2", "3"]);
    assert_eq!(values(xml, "(//s)[2]//@*").unwrap(), ["3", "4"]);
    assert_eq!(values(xml, "//u//@b").unwrap(), ["5"]);
    assert_eq!(values(xml, "/r/s//@b").unwrap(), ["2", "3"]);
}

// --- //text() and //node() under an element include the element's own text, in document order.

#[test]
fn descendant_text_includes_the_context_elements_own_text() {
    let xml = "<r><s b='1'><s b='2'>t<!--c--></s>u</s></r>";
    assert_eq!(values(xml, "/r/s//text()").unwrap(), ["t", "u"]);
    assert_eq!(values(xml, "/r/s//node()").unwrap(), ["t", "t", "c", "u"]);
    assert_eq!(one(xml, "count(/r/s//node())"), "4");
    assert_eq!(values(xml, "(//s)[2]//text()").unwrap(), ["t"]);
}

// --- //x[pred] below an element x leaves that element out, as //x without a predicate does.

#[test]
fn descendant_predicates_leave_out_the_context_element() {
    let xml = "<r><section n='1'><section n='2'><section n='3'/></section></section></r>";
    assert_eq!(values(xml, "//section//section/@n").unwrap(), ["2", "3"]);
    assert_eq!(values(xml, "//section//section[@n]/@n").unwrap(), ["2", "3"]);
    assert_eq!(values(xml, "/r/section//section[1]/@n").unwrap(), ["2", "3"]);
    assert_eq!(values(xml, "(//section)[2]//section[@n]/@n").unwrap(), ["3"]);
    // below a self-closing element, or a comment, there is nothing to find
    let xml = r#"<r><b n="1"/><!--c--><b n="2"><b n="3"/></b></r>"#;
    assert_eq!(every_way(xml, "//b//b[@n]/@n"), ["3"]);
    assert!(every_way(xml, "//comment()//b[@n]").is_empty());
}

// --- Predicates on //text() and //node(): text nodes are candidates, close tags are not.

#[test]
fn predicates_on_descendant_text_and_nodes() {
    let xml = "<r><s>Blood x<!--c--></s><s>y<b/>Blood z</s></r>";
    assert_eq!(values(xml, "//text()[contains(., 'Blood')]").unwrap(), ["Blood x", "Blood z"]);
    assert_eq!(values(xml, "//text()[1]").unwrap(), ["Blood x", "y"]);
    assert_eq!(values(xml, "//s//text()[last()]").unwrap(), ["Blood x", "Blood z"]);
    assert_eq!(one(xml, "count(//node()[true()])"), one(xml, "count(//node())"));
    assert_eq!(one(xml, "count(//node()[true()])"), "8");
    assert_eq!(values(xml, "//s//node()[2]").unwrap(), ["c", ""]);
    assert_eq!(values(xml, "name(//text()[. = 'y']/..)").unwrap(), ["s"]);
}

// --- contains() and starts-with() read a literal, a lone attribute and text() in place: the same
// answers as the long way round.

#[test]
fn string_arguments_read_in_place() {
    let xml = r#"<r><a d="Blood &amp; x">mg &lt; 5<b/>tail</a><a d="none">no</a><a><!--c-->Blood</a><a/></r>"#;
    for (fast, slow) in [
        ("//a[contains(text(), 'mg <')]", "//a[contains(string(text()), 'mg <')]"),
        ("//a[contains(text(), 'tail')]", "//a[contains(string(text()), 'tail')]"),
        ("//a[contains(text(), 'Blood')]", "//a[contains(string(child::text()[1]), 'Blood')]"),
        ("//a[contains(@d, '& x')]", "//a[contains(string(@d), '& x')]"),
        ("//a[starts-with(@d, 'Blood &')]", "//a[starts-with(string(@d), 'Blood &')]"),
        ("//a[contains(@nope, '')]", "//a[contains(string(@nope), '')]"),
        ("//a[starts-with(text(), '')]", "//a[starts-with(string(text()), '')]"),
        ("//a[contains('mg', text())]", "//a[contains('mg', string(text()))]"),
    ] {
        assert_eq!(values(xml, fast).unwrap(), values(xml, slow).unwrap(), "{fast}");
    }
    assert_eq!(one(xml, "count(//a[contains(text(), 'mg <')])"), "1");
    assert_eq!(one(xml, "count(//a[contains(text(), 'tail')])"), "0");
    assert_eq!(one(xml, "count(//a[starts-with(text(), '')])"), "4");
}

// --- An attribute is found by its name outside quoted values, never inside another attribute's
// value (issue #2).

#[test]
fn attribute_names_inside_other_values_are_not_attributes() {
    let xml = r#"<r><obs note="see code='5' here" code="7"/><obs note="code='9'"/><obs n='a code="3"' code='4'/></r>"#;
    assert_eq!(values(xml, "//obs/@code").unwrap(), ["7", "4"]);
    assert_eq!(values(xml, "string(//obs[1]/@code)").unwrap(), ["7"]);
    assert_eq!(one(xml, "count(//obs[@code])"), "2");
    assert_eq!(one(xml, "count(//obs[@code='5'])"), "0");
    assert_eq!(one(xml, "count(//obs[@code='9'])"), "0");
    assert_eq!(one(xml, "count(//*[@code='7'])"), "1");
    assert_eq!(one(xml, "count(//obs[@code='3'])"), "0");
    assert_eq!(values(xml, "//obs[contains(@code, '7')]/@note").unwrap(), ["see code='5' here"]);
    assert_eq!(values(xml, "//obs[2]/@note").unwrap(), ["code='9'"]);
}

// --- The namespace axis as XPath 1.0 section 5.4 has it: every namespace in scope, inherited, the
// default one unless undeclared with xmlns="", and xml; filtered by prefix; string value the URI,
// name the prefix. (libxml2 agrees except under xmlns="", where it keeps an empty default.)

#[test]
fn namespace_axis() {
    let xml = r#"<C xmlns:xsi="X" xmlns:sdtc="S" xmlns="V" note="xmlns:fake='F'"><p><sdtc:r/><ns2:r xmlns:ns2="S2"/><q xmlns=""><t xml:lang="en"/></q></p></C>"#;
    const XML: &str = "http://www.w3.org/XML/1998/namespace";
    assert_eq!(one(xml, "count(/C/namespace::*)"), "4");
    assert_eq!(one(xml, "count(//p/namespace::*)"), "4");
    assert_eq!(one(xml, "count(//ns2:r/namespace::*)"), "5");
    assert_eq!(one(xml, "count(//q/namespace::*)"), "3");
    assert_eq!(one(xml, "count(//t/namespace::*)"), "3");
    assert_eq!(one(xml, "count(//namespace::*)"), "23");
    assert_eq!(one(xml, "count(/C/namespace::node())"), "4");
    assert_eq!(one(xml, "count(/C/namespace::text())"), "0");
    assert_eq!(one(xml, "count(/C/namespace::sdtc)"), "1");
    assert_eq!(one(xml, "count(/C/namespace::fake)"), "0");
    assert_eq!(values(xml, "string(/C/namespace::sdtc)").unwrap(), ["S"]);
    assert_eq!(values(xml, "string(/C/namespace::xml)").unwrap(), [XML]);
    assert_eq!(values(xml, "string(/C/namespace::*[name()=''])").unwrap(), ["V"]);
    assert_eq!(values(xml, "string(//ns2:r/namespace::ns2)").unwrap(), ["S2"]);
    assert_eq!(values(xml, "name(/C/namespace::sdtc)").unwrap(), ["sdtc"]);
    assert_eq!(values(xml, "local-name(/C/namespace::sdtc)").unwrap(), ["sdtc"]);
    assert_eq!(values(xml, "namespace-uri(/C/namespace::sdtc)").unwrap(), [""]);
    assert_eq!(one(xml, "count(/C/namespace::*/..)"), "1");
    assert_eq!(one(xml, "count(/C/namespace::*[. = 'S'])"), "1");
    assert_eq!(values(xml, "namespace-uri(//t/@xml:lang)").unwrap(), [XML]);
    // Declarations are not attributes, and names stay as written.
    assert_eq!(one(xml, "count(/C/@*)"), "1");
    assert_eq!(values(xml, "namespace-uri(//sdtc:r)").unwrap(), ["S"]);
    assert_eq!(values(xml, "namespace-uri(//ns2:r)").unwrap(), ["S2"]);
}

// --- get_namespace_decls reads the tag's own declarations, not text inside a value.

#[test]
fn namespace_declarations_are_attributes_not_text() {
    let xml = r#"<C xmlns="V" note="see xmlns:fake='F'" xmlns:sdtc="S" xmlns:xsi='X'/>"#;
    let index = simdxml::parse(xml.as_bytes()).unwrap();
    assert_eq!(index.get_namespace_decls(0), [("sdtc", "S"), ("xsi", "X")]);
}

// --- //x below a self-closing tag, a comment or a PI finds nothing, with or without the tag-name
// index (which used to panic on the empty range, and a comment used to scan to the end).

#[test]
fn nothing_below_empty_tags_and_comments() {
    let xml = r#"<r><b n="1"/><!--c--><p:a/><b n="2"><b n="3"/><p:a n="4"/></b></r>"#;
    assert_eq!(every_way(xml, "//b//b/@n"), ["3"]);
    assert_eq!(every_way(xml, "//b//p:a/@n"), ["4"]);
    assert_eq!(every_way(xml, "//node()//p:a/@n"), ["4"]);
    assert!(every_way(xml, "//comment()//b").is_empty());
    assert!(every_way(xml, "//comment()//text()").is_empty());
    assert!(every_way(xml, "//p:a//b").is_empty());
}

// --- Document order: the root node first, an element before its namespace nodes and its
// attributes, and those before its children.

#[test]
fn document_order_of_root_and_attributes() {
    let xml = r#"<r><a x="v"><b/></a></r>"#;
    assert_eq!(one(xml, "name((//b/ancestor::node())[2])"), "r");
    assert_eq!(values(xml, "/r/a/@x/ancestor-or-self::node()").unwrap(), ["", "", "", "v"]);
    assert_eq!(values(xml, "/r/a/@x | /r/a").unwrap(), ["", "v"]);
    assert_eq!(values(xml, "/r/a/b | /r/a/@x").unwrap(), ["v", ""]);
    assert_eq!(one(xml, "count((/r | /)[1]/r)"), "1");
}

// --- A namespace declaration is no attribute in a predicate either, whichever way the path is
// evaluated (pugixml and libxml2 agree).

#[test]
fn namespace_declarations_are_not_attributes_in_predicates() {
    let xml = r#"<r xmlns="urn:x" xmlns:p="urn:p"><s xmlns="urn:x"/></r>"#;
    for xpath in [
        "count(//r[@xmlns='urn:x'])",
        "count(/r[@xmlns='urn:x'])",
        "count(//*[@xmlns='urn:x'])",
        "count(//s['urn:x'=@xmlns])",
        "count(//r[@xmlns])",
        "count(//r[@xmlns:p='urn:p'])",
        "count(//*[@xmlns:p])",
    ] {
        assert_eq!(one(xml, xpath), "0", "{xpath}");
    }
}

// --- following, preceding and the sibling axes list text, comments and elements, from an
// element, a text node or an attribute, in the same order with or without the indices (XPath 1.0
// section 2.2: the attribute's element is its parent, so its children follow the attribute).

const AXES: &str = r#"<r>t1<a n="1">ta<b n="2"/>tb</a><!--c-->t2<d n="3"/>t3</r>"#;

#[test]
fn following_and_preceding_list_every_node_kind() {
    let ta = "//text()[. = 'ta']";
    let tb = "//text()[. = 'tb']";
    let cases: &[(&str, &[&str])] = &[
        ("//b/following::node()", &["tb", "c", "t2", "", "t3"]),
        ("//b/following::text()", &["tb", "t2", "t3"]),
        ("//a/following::text()", &["t2", "t3"]),
        ("//a/following::comment()", &["c"]),
        ("//d/following::node()", &["t3"]),
        ("/r/following::node()", &[]),
        ("//d/preceding::node()", &["t1", "tatb", "ta", "", "tb", "c", "t2"]),
        ("//d/preceding::text()[1]", &["t2"]),
        ("//d/preceding::node()[2]", &["c"]),
        ("//d/preceding::*/@n", &["1", "2"]),
        ("//a/@n/following::node()", &["ta", "", "tb", "c", "t2", "", "t3"]),
        ("//a/@n/preceding::node()", &["t1"]),
        ("//comment()/following::node()", &["t2", "", "t3"]),
        ("//comment()/preceding::node()[1]", &["tb"]),
    ];
    for (xpath, expected) in cases {
        assert_eq!(every_way(AXES, xpath), *expected, "{xpath}");
    }
    let from_text: &[(String, &[&str])] = &[
        (format!("{ta}/following::node()"), &["", "tb", "c", "t2", "", "t3"]),
        (format!("{ta}/following::*/@n"), &["2", "3"]),
        (format!("{tb}/preceding::node()"), &["t1", "ta", ""]),
        (format!("{tb}/preceding::node()[1]"), &[""]),
    ];
    for (xpath, expected) in from_text {
        assert_eq!(every_way(AXES, xpath), *expected, "{xpath}");
    }
}

#[test]
fn sibling_axes_list_every_node_kind() {
    let cases: &[(&str, &[&str])] = &[
        ("//a/following-sibling::node()", &["c", "t2", "", "t3"]),
        ("//a/following-sibling::text()", &["t2", "t3"]),
        ("//d/preceding-sibling::node()", &["t1", "tatb", "c", "t2"]),
        ("//d/preceding-sibling::node()[1]", &["t2"]),
        ("//d/preceding-sibling::*[1]/@n", &["1"]),
        ("//text()[. = 'ta']/following-sibling::node()", &["", "tb"]),
        ("//text()[. = 'tb']/preceding-sibling::node()", &["ta", ""]),
        ("//text()[. = 't2']/preceding-sibling::*[1]/@n", &["1"]),
        ("//text()[. = 't2']/following-sibling::node()[1]", &[""]),
        ("//@n/following-sibling::node()", &[]),
        ("//@n/preceding-sibling::node()", &[]),
        ("/r/following-sibling::node()", &[]),
    ];
    for (xpath, expected) in cases {
        assert_eq!(every_way(AXES, xpath), *expected, "{xpath}");
    }
}

// --- A comment has no descendants: the descendant axes from one stop at the comment (they used to
// run to the end of the document, the nodes after it counted as below it).

#[test]
fn comments_have_no_descendants() {
    let xml = "<r><c><a><b/><!--k--><b><b/></b>t</a></c></r>";
    assert_eq!(one(xml, "count(//descendant::b[2])"), "1");
    assert!(every_way(xml, "//comment()/descendant::node()").is_empty());
    assert_eq!(every_way(xml, "//comment()/descendant-or-self::node()"), ["k"]);
    assert_eq!(one(xml, "count(//comment()/descendant::text())"), "0");
}

// --- xpath() returns a union as a node-set, as eval() does: duplicates once, in document order
// (it sorted text nodes by their index among text, against elements by theirs among tags).

#[test]
fn xpath_unions_are_node_sets() {
    let xml = r#"<r><a x="1">t</a><b/></r>"#;
    let index = simdxml::parse(xml.as_bytes()).unwrap();
    let nodes = index.xpath("//text() | //b | //a/@x | //a/@x | /r/a").unwrap();
    let strings: Vec<String> = nodes.iter().map(|n| node_string_value(&index, *n)).collect();
    assert_eq!(strings, ["t", "1", "t", ""]);
    assert_eq!(every_way(xml, "//text() | //b | //a/@x | //a/@x | /r/a"), ["t", "1", "t", ""]);
}

// --- A string is a number only as XPath writes one (section 4.4): optional whitespace and minus
// sign, digits with at most one point, whitespace. Exponents, a plus sign, inf and NaN are NaN.

#[test]
fn strings_convert_to_numbers_as_xpath_writes_them() {
    for (text, number) in [
        ("12", "12"), (" 12.5\n", "12.5"), ("-.5", "-0.5"), ("5.", "5"), ("-0", "0"),
        ("1e5", "NaN"), ("+1", "NaN"), ("inf", "NaN"), ("NaN", "NaN"), ("infinity", "NaN"),
        (".", "NaN"), ("", "NaN"), ("--1", "NaN"), ("- 1", "NaN"), ("1.2.3", "NaN"),
        ("0x10", "NaN"), ("\u{a0}1", "NaN"),
    ] {
        assert_eq!(one("<r/>", &format!("string(number('{text}'))")), number, "{text:?}");
    }
    let xml = r#"<r><v n="1e5"/><v n="7"/><v n="inf"/></r>"#;
    assert_eq!(one(xml, "count(//v[@n > 1])"), "1");
    assert_eq!(one(xml, "string(sum(//v[@n = 7]/@n))"), "7");
}

// --- A compiled expression gives its value, a node-set or a number, string or boolean, from the
// root or from any node, and says whether it uses the child and close-tag indices.

#[test]
fn compiled_expressions_from_the_root_and_from_a_node() {
    use simdxml::CompiledXPath;
    let xml = r#"<r><e><c code="1" n="A"/></e><e><c code="2"/><o/><o/></e></r>"#;
    let index = simdxml::parse(xml.as_bytes()).unwrap();
    let value = |xpath: &str| CompiledXPath::compile(xpath).unwrap().eval_value(&index).unwrap();
    let strings = |result: XPathResult| match result {
        XPathResult::NodeSet(nodes) => nodes.iter().map(|n| node_string_value(&index, *n)).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert_eq!(strings(value("//c/@code")), ["1", "2"]);
    assert_eq!(strings(value("r/e/c/@code")), ["1", "2"], "a relative path starts at the root");
    assert!(matches!(value("count(//o)"), XPathResult::Number(n) if n == 2.0));
    assert!(matches!(value("count(//o) > 1"), XPathResult::Boolean(true)));
    assert!(matches!(value("string(//c/@n)"), XPathResult::String(s) if s == "A"));

    let entries = strings(value("//e"));
    assert_eq!(entries.len(), 2);
    let XPathResult::NodeSet(entries) = value("//e") else { panic!() };
    let from = |xpath: &str, node| CompiledXPath::compile(xpath).unwrap().eval_from(&index, node).unwrap();
    assert_eq!(strings(from(".//c/@code", entries[1])), ["2"]);
    assert_eq!(strings(from("c/@n", entries[0])), ["A"]);
    assert!(strings(from("c/@n", entries[1])).is_empty());
    assert_eq!(strings(from("//c/@code", entries[1])), ["1", "2"], "an absolute path ignores the node");
    assert_eq!(strings(from("../e/c/@code | c/@code", entries[0])), ["1", "2"]);
    assert_eq!(strings(from("(c | o)[2]", entries[1])), [""]);
    assert!(matches!(from("count(o)", entries[1]), XPathResult::Number(n) if n == 2.0));
    assert!(matches!(from("count(o)", entries[0]), XPathResult::Number(n) if n == 0.0));
    assert!(matches!(from("string(c/@code)", entries[0]), XPathResult::String(s) if s == "1"));
    assert!(matches!(from("c/@code = '2'", entries[1]), XPathResult::Boolean(true)));

    // the same with the indices built
    let mut index = simdxml::parse(xml.as_bytes()).unwrap();
    index.ensure_indices();
    let XPathResult::NodeSet(entries) = CompiledXPath::compile("//e").unwrap().eval_value(&index).unwrap() else { panic!() };
    let XPathResult::NodeSet(codes) = CompiledXPath::compile(".//c/@code").unwrap().eval_from(&index, entries[1]).unwrap() else { panic!() };
    assert_eq!(codes.iter().map(|n| node_string_value(&index, *n)).collect::<Vec<_>>(), ["2"]);
}

#[test]
fn compiled_expressions_say_whether_they_use_the_indices() {
    use simdxml::CompiledXPath;
    let needs = |xpath: &str| CompiledXPath::compile(xpath).unwrap().needs_indices();
    assert!(!needs("//code/@code"));
    assert!(!needs("count(//entry)"));
    assert!(!needs("//*[@code='x']"));
    assert!(needs("//section/title"));
    assert!(needs("count(//section//entry) > 1"), "an operand of an operator counts");
    assert!(needs("-count(//section/entry)"));
    assert!(!needs("count(//entry) + 1"));
}

#[test]
fn compile_errors_name_what_is_wrong() {
    let error = |xpath: &str| simdxml::CompiledXPath::compile(xpath).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(error("foo(//a) > 1").contains("Unknown function: foo()"));
    assert!(error("frobnicate(//a)").contains("Unknown function: frobnicate()"));
    assert!(error("count(//a) >").contains("ends before it is complete"));
    assert!(error("count(//entry").contains("the ( at character 6 is not closed"));
    assert!(error("//a[@x='1'").contains("the [ at character 4 is not closed"));
    assert!(error("//a[@x='1]").contains("the ' at character 8 is not closed"));
    assert!(error("//a]").contains("the ] at character 4 closes nothing"));
    assert!(error("//a b").contains("trailing input: 'b'"));
    assert!(error("  ").contains("the XPath is empty"));
}

/// A name starts with a letter or an underscore (XML 1.0 NameStartChar, as XPath reads names): a
/// digit, a minus sign or a period starts a number, not an element's name.
#[test]
fn numbers_are_not_names() {
    let index = simdxml::parse(br#"<r><a n="2">5</a></r>"#).unwrap();
    let value = |xpath: &str| match simdxml::CompiledXPath::compile(xpath).unwrap().eval_value(&index).unwrap() {
        simdxml::xpath::XPathResult::Number(n) => n.to_string(),
        other => format!("{other:?}"),
    };
    assert_eq!(value("42"), "42");
    assert_eq!(value("1.5"), "1.5");
    assert_eq!(value("-1"), "-1");
    assert_eq!(value(".5"), "0.5");
    assert_eq!(value("//a + 1"), "6");
    assert_eq!(value("2 * //a/@n"), "4");
    assert_eq!(value("count(//_x) + count(//a)"), "1");
}

/// A number literal has at most one decimal point (XPath 1.0 Number): `1.2.3` is an error, as in
/// libxml2 and pugixml, never NaN. An exponent is read as libxml2 reads it.
#[test]
fn number_literals_have_one_decimal_point() {
    let index = simdxml::parse(b"<r/>").unwrap();
    let value = |xpath: &str| match simdxml::CompiledXPath::compile(xpath).map(|c| c.eval_value(&index)) {
        Ok(Ok(simdxml::xpath::XPathResult::Number(n))) => n.to_string(),
        Ok(other) => format!("{other:?}"),
        Err(e) => format!("error: {e}"),
    };
    assert!(value("1.2.3").starts_with("error"), "{}", value("1.2.3"));
    assert!(value("1 + 1..2").starts_with("error"), "{}", value("1 + 1..2"));
    assert_eq!(value("2."), "2");
    assert_eq!(value("1e5"), "100000");
    assert_eq!(value("1 + 1e1"), "11");
}

/// The sum of no nodes is 0, as XPath adds from 0 (libxml2 and pugixml give 0): not -0, which
/// prints as `-0` where a caller shows the number's sign.
#[test]
fn empty_sums_are_zero() {
    let index = simdxml::parse(b"<r><a>-0</a><b>2</b></r>").unwrap();
    let value = |xpath: &str| match simdxml::CompiledXPath::compile(xpath).unwrap().eval_value(&index).unwrap() {
        simdxml::xpath::XPathResult::Number(n) => n,
        other => panic!("{xpath}: {other:?}"),
    };
    for xpath in ["sum(//none)", "sum(/r/a)", "sum(//none) + 0"] {
        let n = value(xpath);
        assert!(n == 0.0 && n.is_sign_positive(), "{xpath}: {n:?}");
    }
    assert_eq!(value("sum(//b)"), 2.0);
}
