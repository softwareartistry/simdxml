//! Nom-based XPath 1.0 parser.
//!
//! Parses XPath expression strings into the [`XPathExpr`] AST defined in
//! [`super::ast`]. Covers the full XPath 1.0 grammar including:
//!
//! - Absolute and relative location paths (`/a/b`, `a/b`)
//! - Abbreviated syntax (`//`, `..`, `@`, `.`)
//! - All 13 axes (`child::`, `descendant-or-self::`, etc.)
//! - Node tests (`name`, `*`, `text()`, `node()`, `comment()`, `processing-instruction()`)
//! - Predicates with arbitrary nesting (`[position()=1]`, `[@attr='val']`)
//! - Operators (`and`, `or`, `=`, `!=`, `<`, `>`, `+`, `-`, `*`, `div`, `mod`)
//! - Function calls (`contains()`, `starts-with()`, `count()`, `string-length()`, etc.)
//! - Union expressions (`a | b`)
//!
//! Entry points: [`parse_xpath`] for full expressions, [`parse_xpath_predicate_expr`]
//! for standalone predicate/arithmetic expressions.

use nom::{
    branch::alt,
    bytes::complete::{tag, take_while1},
    character::complete::{char, multispace0},
    sequence::{delimited, pair, preceded},
    IResult,
};

use super::ast::*;
use crate::error::{Result, SimdXmlError};

/// Parse a standalone predicate expression (for arithmetic, string, boolean evaluation).
pub fn parse_xpath_predicate_expr(input: &str) -> Result<XPathExpr> {
    parse_whole(input, predicate_expr).map_err(|failure| failure.error)
}

/// Parse an XPath 1.0 expression string.
pub fn parse_xpath(input: &str) -> Result<XPathExpr> {
    parse_whole(input, xpath_expr).map_err(|failure| failure.error)
}

/// Why a parse failed, and how far into the (trimmed) input it read first.
pub(crate) struct ParseFailure {
    pub(crate) read: usize,
    pub(crate) error: SimdXmlError,
}

/// [`parse_xpath`], saying how far it read when it fails.
pub(crate) fn parse_path_grammar(input: &str) -> std::result::Result<XPathExpr, ParseFailure> {
    parse_whole(input, xpath_expr)
}

/// [`parse_xpath_predicate_expr`], saying how far it read when it fails.
pub(crate) fn parse_full_grammar(input: &str) -> std::result::Result<XPathExpr, ParseFailure> {
    parse_whole(input, predicate_expr)
}

/// `parser` over all of `input`, with an error that says what it could not read: the input left
/// over, or the end coming too soon. A call to a function XPath does not define has read it all.
fn parse_whole(
    input: &str,
    parser: fn(&str) -> IResult<&str, XPathExpr>,
) -> std::result::Result<XPathExpr, ParseFailure> {
    let input = input.trim();
    let failure = |rest: &str, message: String| ParseFailure {
        read: input.len() - rest.len(),
        error: SimdXmlError::XPathParseError(message),
    };
    if input.is_empty() {
        return Err(failure("", "the XPath is empty".into()));
    }
    let unbalanced = |error: ParseFailure| match unbalanced(input) {
        // The same whichever grammar reads it: as if read whole.
        Some(message) => ParseFailure { read: input.len(), error: SimdXmlError::XPathParseError(message) },
        None => error,
    };
    match parser(input) {
        Ok(("", expr)) => check_functions(&expr)
            .map(|()| expr)
            .map_err(|error| ParseFailure { read: input.len(), error }),
        Ok((rest, _)) => Err(unbalanced(failure(rest, format!("Unexpected trailing input: '{rest}'")))),
        Err(nom::Err::Error(e) | nom::Err::Failure(e)) if e.input.trim().is_empty() => {
            Err(unbalanced(failure("", "the XPath ends before it is complete".into())))
        }
        Err(nom::Err::Error(e) | nom::Err::Failure(e)) => {
            Err(unbalanced(failure(e.input, format!("Unexpected input: '{}'", e.input))))
        }
        Err(nom::Err::Incomplete(_)) => {
            Err(unbalanced(failure("", "the XPath ends before it is complete".into())))
        }
    }
}

/// The first bracket or quote of `input` left open or closed without opening, as an error message:
/// the most common reason an XPath cannot be read, which nom, backtracking, reports far from it.
fn unbalanced(input: &str) -> Option<String> {
    let mut open: Vec<(usize, char)> = Vec::new();
    let mut chars = input.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\'' | '"' => {
                if !chars.by_ref().any(|(_, d)| d == c) {
                    return Some(format!("the {c} at character {} is not closed", at + 1));
                }
            }
            '(' | '[' => open.push((at, c)),
            ')' | ']' => {
                let opener = if c == ')' { '(' } else { '[' };
                if !matches!(open.pop(), Some((_, o)) if o == opener) {
                    return Some(format!("the {c} at character {} closes nothing", at + 1));
                }
            }
            _ => {}
        }
    }
    open.pop().map(|(at, c)| format!("the {c} at character {} is not closed", at + 1))
}

/// The XPath 1.0 core function library (section 4): the only function names an expression may call.
const CORE_FUNCTIONS: [&str; 27] = [
    "last", "position", "count", "id", "local-name", "namespace-uri", "name",
    "string", "concat", "starts-with", "contains", "substring-before", "substring-after",
    "substring", "string-length", "normalize-space", "translate",
    "boolean", "not", "true", "false", "lang",
    "number", "sum", "floor", "ceiling", "round",
];

/// Reject a call to a function XPath 1.0 does not define, anywhere in the expression (predicates
/// included), when the expression is parsed: as libxml2 and pugixml do, so a misspelt name is an
/// error even where it is never evaluated, never an empty result.
fn check_functions(expr: &XPathExpr) -> Result<()> {
    fn steps(steps: &[Step]) -> Result<()> {
        steps.iter().flat_map(|s| &s.predicates).try_for_each(check_functions)
    }
    match expr {
        XPathExpr::FunctionCall(name, args) => {
            if !CORE_FUNCTIONS.contains(&name.as_str()) {
                return Err(SimdXmlError::XPathParseError(format!("Unknown function: {name}()")));
            }
            args.iter().try_for_each(check_functions)
        }
        XPathExpr::LocationPath(path) => steps(&path.steps),
        XPathExpr::BinaryOp(l, _, r) => check_functions(l).and_then(|()| check_functions(r)),
        XPathExpr::UnaryMinus(e) => check_functions(e),
        XPathExpr::Union(es) => es.iter().try_for_each(check_functions),
        XPathExpr::FilterPath(e, st) => check_functions(e).and_then(|()| steps(st)),
        XPathExpr::GlobalFilter(e, preds) => {
            check_functions(e).and_then(|()| preds.iter().try_for_each(check_functions))
        }
        XPathExpr::StringLiteral(_) | XPathExpr::NumberLiteral(_) => Ok(()),
    }
}

fn xpath_expr(input: &str) -> IResult<&str, XPathExpr> {
    alt((parenthesized_filter, function_path_expr, union_expr, location_path_expr))(input)
}

/// Function call, then predicates and a path, as [`filter_tail`] reads them: `id('x')/p[1]`.
fn function_path_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (input, func) = function_call_expr(input)?;
    filter_tail(input, func)
}

/// Parenthesized filter: `(expr)`, then predicates and a path, as [`filter_tail`] reads them.
fn parenthesized_filter(input: &str) -> IResult<&str, XPathExpr> {
    let (input, _) = char('(')(input)?;
    let (input, _) = multispace0(input)?;
    let (input, inner) = xpath_expr(input)?;
    let (input, _) = multispace0(input)?;
    let (input, _) = char(')')(input)?;
    filter_tail(input, inner)
}

/// The rest of a filter expression after its primary (XPath 1.0 [20] FilterExpr and [19]
/// PathExpr): any predicates, applied to the primary's whole node-set in document order, then
/// optionally `/` or `//` and a relative path from each node they leave. So `(//code)[3]/@code`
/// is the third `code` of the document's, then its `@code`; `(//a)/b` takes every `b` of each `a`.
fn filter_tail(input: &str, primary: XPathExpr) -> IResult<&str, XPathExpr> {
    let (input, preds) = predicates(input)?;
    let expr = if preds.is_empty() {
        primary
    } else {
        XPathExpr::GlobalFilter(Box::new(primary), preds)
    };
    if !input.starts_with('/') {
        return Ok((input, expr));
    }
    let (input, steps) = parse_continuation_steps(input)?;
    if steps.is_empty() {
        Ok((input, expr))
    } else {
        Ok((input, XPathExpr::FilterPath(Box::new(expr), steps)))
    }
}

fn union_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (input, first) = location_path_expr(input)?;
    let (input, rest) = nom::multi::many0(preceded(
        delimited(multispace0, char('|'), multispace0),
        location_path_expr,
    ))(input)?;

    if rest.is_empty() {
        Ok((input, first))
    } else {
        let mut all = vec![first];
        all.extend(rest);
        Ok((input, XPathExpr::Union(all)))
    }
}

/// Parse continuation steps after a primary expression: /p, //p, /p[1]/q
fn parse_continuation_steps(input: &str) -> IResult<&str, Vec<Step>> {
    let mut steps = Vec::new();
    let mut input = input;

    loop {
        if input.starts_with("//") {
            input = &input[2..];
            steps.push(Step {
                axis: Axis::DescendantOrSelf,
                node_test: NodeTest::Node,
                predicates: vec![],
            });
            let (rest, s) = step(input)?;
            steps.push(s);
            input = rest;
        } else if input.starts_with('/') {
            input = &input[1..];
            if input.is_empty() || input.starts_with('|') || input.starts_with(')') {
                break;
            }
            let (rest, s) = step(input)?;
            steps.push(s);
            input = rest;
        } else {
            break;
        }
    }

    Ok((input, steps))
}

fn location_path_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (input, path) = location_path(input)?;
    Ok((input, XPathExpr::LocationPath(path)))
}

fn location_path(input: &str) -> IResult<&str, LocationPath> {
    alt((absolute_path, abbreviated_descendant_path, relative_path))(input)
}

/// Absolute path: /step/step/...
fn absolute_path(input: &str) -> IResult<&str, LocationPath> {
    let (input, _) = char('/')(input)?;

    // Check for // at root
    if input.starts_with('/') {
        let input = &input[1..]; // consume second /
        let (input, first) = step(input)?;
        let mut steps = vec![
            Step {
                axis: Axis::DescendantOrSelf,
                node_test: NodeTest::Node,
                predicates: vec![],
            },
            first,
        ];
        // Parse remaining steps with // support
        let (input, more) = parse_continuation_steps(input)?;
        steps.extend(more);
        Ok((
            input,
            LocationPath {
                absolute: true,
                steps,
            },
        ))
    } else if input.is_empty() || input.starts_with('|') || input.starts_with(')') || input.starts_with(']') {
        // Bare / — select root
        Ok((
            input,
            LocationPath {
                absolute: true,
                steps: vec![],
            },
        ))
    } else {
        let (input, first) = step(input)?;
        let mut steps = vec![first];
        let (input, more) = parse_continuation_steps(input)?;
        steps.extend(more);
        Ok((
            input,
            LocationPath {
                absolute: true,
                steps,
            },
        ))
    }
}

/// Abbreviated descendant: //step/step/...
fn abbreviated_descendant_path(input: &str) -> IResult<&str, LocationPath> {
    let (input, _) = tag("//")(input)?;
    let (input, first) = step(input)?;
    let mut all_steps = vec![
        Step {
            axis: Axis::DescendantOrSelf,
            node_test: NodeTest::Node,
            predicates: vec![],
        },
        first,
    ];
    let (input, more) = parse_continuation_steps(input)?;
    all_steps.extend(more);
    Ok((
        input,
        LocationPath {
            absolute: true,
            steps: all_steps,
        },
    ))
}

/// Relative path: step/step/...
fn relative_path(input: &str) -> IResult<&str, LocationPath> {
    let (input, first) = step(input)?;
    let mut steps = vec![first];
    let (input, more) = parse_continuation_steps(input)?;
    steps.extend(more);
    Ok((
        input,
        LocationPath {
            absolute: false,
            steps,
        },
    ))
}

/// A single step: axis::nodetest[predicate]
fn step(input: &str) -> IResult<&str, Step> {
    let (input, _) = multispace0(input)?;

    // Check for abbreviated axes
    if input.starts_with("..") {
        let (input, _) = tag("..")(input)?;
        return Ok((
            input,
            Step {
                axis: Axis::Parent,
                node_test: NodeTest::Node,
                predicates: vec![],
            },
        ));
    }
    if input.starts_with('.') && !input[1..].starts_with('.') {
        let (input, _) = char('.')(input)?;
        return Ok((
            input,
            Step {
                axis: Axis::SelfAxis,
                node_test: NodeTest::Node,
                predicates: vec![],
            },
        ));
    }

    // Check for @attr (abbreviated attribute axis)
    if input.starts_with('@') {
        let (input, _) = char('@')(input)?;
        let (input, test) = node_test(input)?;
        let (input, preds) = predicates(input)?;
        return Ok((
            input,
            Step {
                axis: Axis::Attribute,
                node_test: test,
                predicates: preds,
            },
        ));
    }

    // Check for explicit axis:: syntax
    if let Ok((rest, axis)) = axis_specifier(input) {
        let (rest, test) = node_test(rest)?;
        let (rest, preds) = predicates(rest)?;
        return Ok((
            rest,
            Step {
                axis,
                node_test: test,
                predicates: preds,
            },
        ));
    }

    // Default: child axis
    let (input, test) = node_test(input)?;
    let (input, preds) = predicates(input)?;
    Ok((
        input,
        Step {
            axis: Axis::Child,
            node_test: test,
            predicates: preds,
        },
    ))
}

fn axis_specifier(input: &str) -> IResult<&str, Axis> {
    let (input, name) = take_while1(|c: char| c.is_alphanumeric() || c == '-')(input)?;
    let (input, _) = tag("::")(input)?;
    let (input, _) = multispace0(input)?;  // XPath allows whitespace after ::
    let axis = match name {
        "child" => Axis::Child,
        "descendant" => Axis::Descendant,
        "parent" => Axis::Parent,
        "ancestor" => Axis::Ancestor,
        "following-sibling" => Axis::FollowingSibling,
        "preceding-sibling" => Axis::PrecedingSibling,
        "following" => Axis::Following,
        "preceding" => Axis::Preceding,
        "self" => Axis::SelfAxis,
        "descendant-or-self" => Axis::DescendantOrSelf,
        "ancestor-or-self" => Axis::AncestorOrSelf,
        "attribute" => Axis::Attribute,
        "namespace" => Axis::Namespace,
        _ => {
            return Err(nom::Err::Error(nom::error::Error::new(
                input,
                nom::error::ErrorKind::Tag,
            )));
        }
    };
    Ok((input, axis))
}

fn node_test(input: &str) -> IResult<&str, NodeTest> {
    alt((
        node_type_test,
        wildcard_test,
        name_test,
    ))(input)
}

fn node_type_test(input: &str) -> IResult<&str, NodeTest> {
    let (input, name) = take_while1(|c: char| c.is_alphanumeric() || c == '-')(input)?;
    let (input, _) = multispace0(input)?;
    let (input, _) = char('(')(input)?;
    let (input, _) = multispace0(input)?;

    match name {
        "text" => {
            let (input, _) = char(')')(input)?;
            Ok((input, NodeTest::Text))
        }
        "node" => {
            let (input, _) = char(')')(input)?;
            Ok((input, NodeTest::Node))
        }
        "comment" => {
            let (input, _) = char(')')(input)?;
            Ok((input, NodeTest::Comment))
        }
        "processing-instruction" => {
            // processing-instruction() or processing-instruction('name')
            if input.starts_with(')') {
                let (input, _) = char(')')(input)?;
                Ok((input, NodeTest::PI))
            } else {
                // Parse string argument: 'name' or "name"
                let (input, pi_name) = alt((
                    |i| {
                        let (i, _) = char('\'')(i)?;
                        let (i, s) = nom::bytes::complete::take_while(|c| c != '\'')(i)?;
                        let (i, _) = char('\'')(i)?;
                        Ok((i, s))
                    },
                    |i| {
                        let (i, _) = char('"')(i)?;
                        let (i, s) = nom::bytes::complete::take_while(|c| c != '"')(i)?;
                        let (i, _) = char('"')(i)?;
                        Ok((i, s))
                    },
                ))(input)?;
                let (input, _) = multispace0(input)?;
                let (input, _) = char(')')(input)?;
                Ok((input, NodeTest::PIName(pi_name.to_string())))
            }
        }
        _ => {
            Err(nom::Err::Error(nom::error::Error::new(
                input,
                nom::error::ErrorKind::Tag,
            )))
        }
    }
}

fn wildcard_test(input: &str) -> IResult<&str, NodeTest> {
    // Handle both * and prefix:*
    if let Some(rest) = input.strip_prefix('*') {
        return Ok((rest, NodeTest::Wildcard));
    }
    // prefix:* — namespace wildcard
    if !input.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        return Err(nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Alpha)));
    }
    let (rest, prefix) = take_while1(|c: char| c.is_alphanumeric() || c == '-' || c == '_')(input)?;
    let (rest, _) = char(':')(rest)?;
    let (rest, _) = char('*')(rest)?;
    Ok((rest, NodeTest::NamespacedName(prefix.to_string(), "*".to_string())))
}

fn name_test(input: &str) -> IResult<&str, NodeTest> {
    // A name starts with a letter or an underscore: a digit, '-' or '.' starts a number (`42`,
    // `-1`, `.5`), which the full grammar reads.
    if !input.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        return Err(nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Alpha)));
    }
    let (input, name) = take_while1(|c: char| c.is_alphanumeric() || c == '-' || c == '_' || c == '.' || c == ':')(input)?;
    // Reject axis-like names containing :: (e.g., "child::foo" after @)
    if name.contains("::") {
        return Err(nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Tag)));
    }
    if let Some(colon_pos) = name.find(':') {
        let prefix = &name[..colon_pos];
        let local = &name[colon_pos + 1..];
        Ok((
            input,
            NodeTest::NamespacedName(prefix.to_string(), local.to_string()),
        ))
    } else {
        Ok((input, NodeTest::Name(name.to_string())))
    }
}

fn predicates(input: &str) -> IResult<&str, Vec<XPathExpr>> {
    nom::multi::many0(predicate)(input)
}

fn predicate(input: &str) -> IResult<&str, XPathExpr> {
    delimited(
        pair(multispace0, char('[')),
        preceded(multispace0, predicate_expr),
        pair(multispace0, char(']')),
    )(input)
}

/// XPath 1.0 operator precedence (lowest to highest):
/// or < and < equality < relational < additive < multiplicative < unary

fn predicate_expr(input: &str) -> IResult<&str, XPathExpr> {
    or_expr(input)
}

fn or_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (input, left) = and_expr(input)?;
    let (input, _) = multispace0(input)?;
    if input.starts_with("or") && input[2..].starts_with(|c: char| c.is_whitespace()) {
        let (input, _) = tag("or")(input)?;
        let (input, _) = multispace0(input)?;
        let (input, right) = or_expr(input)?;
        Ok((input, XPathExpr::BinaryOp(Box::new(left), BinaryOp::Or, Box::new(right))))
    } else {
        Ok((input, left))
    }
}

fn and_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (input, left) = equality_expr(input)?;
    let (input, _) = multispace0(input)?;
    if input.starts_with("and") && input[3..].starts_with(|c: char| c.is_whitespace()) {
        let (input, _) = tag("and")(input)?;
        let (input, _) = multispace0(input)?;
        let (input, right) = and_expr(input)?;
        Ok((input, XPathExpr::BinaryOp(Box::new(left), BinaryOp::And, Box::new(right))))
    } else {
        Ok((input, left))
    }
}

fn equality_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (mut input, mut left) = relational_expr(input)?;
    loop {
        let (rest, _) = multispace0(input)?;
        if let Ok((rest, op)) = alt::<_, _, nom::error::Error<&str>, _>((
            nom::combinator::map(tag("!="), |_| BinaryOp::Neq),
            nom::combinator::map(char('='), |_| BinaryOp::Eq),
        ))(rest) {
            let (rest, _) = multispace0(rest)?;
            let (rest, right) = relational_expr(rest)?;
            left = XPathExpr::BinaryOp(Box::new(left), op, Box::new(right));
            input = rest;
        } else {
            return Ok((input, left));
        }
    }
}

fn relational_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (mut input, mut left) = additive_expr(input)?;
    loop {
        let (rest, _) = multispace0(input)?;
        if let Ok((rest, op)) = alt::<_, _, nom::error::Error<&str>, _>((
            nom::combinator::map(tag("<="), |_| BinaryOp::Lte),
            nom::combinator::map(tag(">="), |_| BinaryOp::Gte),
            nom::combinator::map(char('<'), |_| BinaryOp::Lt),
            nom::combinator::map(char('>'), |_| BinaryOp::Gt),
        ))(rest) {
            let (rest, _) = multispace0(rest)?;
            let (rest, right) = additive_expr(rest)?;
            left = XPathExpr::BinaryOp(Box::new(left), op, Box::new(right));
            input = rest;
        } else {
            return Ok((input, left));
        }
    }
}

fn additive_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (mut input, mut left) = multiplicative_expr(input)?;
    loop {
        let (rest, _) = multispace0(input)?;
        if let Ok((rest, op)) = alt::<_, _, nom::error::Error<&str>, _>((
            nom::combinator::map(char('+'), |_| BinaryOp::Add),
            nom::combinator::map(char('-'), |_| BinaryOp::Sub),
        ))(rest) {
            let (rest, _) = multispace0(rest)?;
            let (rest, right) = multiplicative_expr(rest)?;
            left = XPathExpr::BinaryOp(Box::new(left), op, Box::new(right));
            input = rest;
        } else {
            return Ok((input, left));
        }
    }
}

fn multiplicative_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (mut input, mut left) = unary_expr(input)?;
    loop {
        let (rest, _) = multispace0(input)?;
        // * is always an operator here (not wildcard — we're past the path level)
        if let Ok((rest, _)) = char::<_, nom::error::Error<&str>>('*')(rest) {
            let (rest, _) = multispace0(rest)?;
            let (rest, right) = unary_expr(rest)?;
            left = XPathExpr::BinaryOp(Box::new(left), BinaryOp::Mul, Box::new(right));
            input = rest;
        } else if rest.starts_with("div") && rest[3..].starts_with(|c: char| !c.is_alphanumeric() && c != '-' && c != '_') {
            // div must be followed by non-name char (word boundary) — reject "div2" etc.
            let rest = &rest[3..];
            let (rest, _) = multispace0(rest)?;
            let (rest, right) = unary_expr(rest)?;
            left = XPathExpr::BinaryOp(Box::new(left), BinaryOp::Div, Box::new(right));
            input = rest;
        } else if rest.starts_with("mod") && rest[3..].starts_with(|c: char| !c.is_alphanumeric() && c != '-' && c != '_') {
            let rest = &rest[3..];
            let (rest, _) = multispace0(rest)?;
            let (rest, right) = unary_expr(rest)?;
            left = XPathExpr::BinaryOp(Box::new(left), BinaryOp::Mod, Box::new(right));
            input = rest;
        } else {
            return Ok((input, left));
        }
    }
}

fn unary_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (input, _) = multispace0(input)?;
    if input.starts_with('-') {
        let (input, _) = char('-')(input)?;
        let (input, expr) = unary_expr(input)?;
        Ok((input, XPathExpr::UnaryMinus(Box::new(expr))))
    } else {
        union_path_expr(input)
    }
}

/// Union path expression: path | path | ...
/// XPath 1.0: UnionExpr ::= PathExpr | UnionExpr '|' PathExpr
/// Only path expressions (not numbers/strings) can be union operands.
fn union_path_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (input, first) = primary_expr_inner(input)?;

    // Only try union if we got a path-like expression (not a literal)
    let is_path = matches!(&first,
        XPathExpr::LocationPath(_)
        | XPathExpr::FunctionCall(_, _)
        | XPathExpr::FilterPath(_, _)
        | XPathExpr::GlobalFilter(_, _)
        | XPathExpr::Union(_)
    );

    if !is_path {
        return Ok((input, first));
    }

    let (input, rest) = nom::multi::many0(preceded(
        delimited(multispace0, char('|'), multispace0),
        primary_expr_inner,
    ))(input)?;

    if rest.is_empty() {
        Ok((input, first))
    } else {
        let mut all = vec![first];
        all.extend(rest);
        Ok((input, XPathExpr::Union(all)))
    }
}

fn primary_expr_inner(input: &str) -> IResult<&str, XPathExpr> {
    let (input, _) = multispace0(input)?;
    alt((
        // A function call or a parenthesised expression may be filtered and continued as a path
        // here too, as in a function's argument: name((//@*)[1]), count((//entry)[1]//code).
        |i| function_call_expr(i).and_then(|(i, e)| filter_tail(i, e)),
        |i| parenthesized_pred_expr(i).and_then(|(i, e)| filter_tail(i, e)),
        string_literal_expr,
        number_literal_expr,
        nested_path_expr,
    ))(input)
}

fn parenthesized_pred_expr(input: &str) -> IResult<&str, XPathExpr> {
    let (input, _) = char('(')(input)?;
    let (input, _) = multispace0(input)?;
    // Support full expressions including union (|) inside parens
    let (input, first) = predicate_expr(input)?;
    let (input, rest) = nom::multi::many0(preceded(
        delimited(multispace0, char('|'), multispace0),
        predicate_expr,
    ))(input)?;
    let (input, _) = multispace0(input)?;
    let (input, _) = char(')')(input)?;
    if rest.is_empty() {
        Ok((input, first))
    } else {
        let mut all = vec![first];
        all.extend(rest);
        Ok((input, XPathExpr::Union(all)))
    }
}

fn function_call_expr(input: &str) -> IResult<&str, XPathExpr> {
    // Function names must start with a letter (not digit or hyphen)
    let first = input.chars().next().ok_or_else(|| nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Alpha)))?;
    if !first.is_alphabetic() {
        return Err(nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Alpha)));
    }
    let (input, name) = take_while1(|c: char| c.is_alphanumeric() || c == '-')(input)?;
    // Reject node type tests (text, node, comment, processing-instruction)
    if matches!(name, "text" | "node" | "comment" | "processing-instruction") {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Tag,
        )));
    }
    let (input, _) = multispace0(input)?; // allow whitespace before '('
    let (input, _) = char('(')(input)?;
    let (input, _) = multispace0(input)?;

    // Parse arguments (comma-separated)
    let (input, args) = if input.starts_with(')') {
        (input, vec![])
    } else {
        let (input, first) = predicate_expr(input)?;
        let (input, rest) = nom::multi::many0(preceded(
            delimited(multispace0, char(','), multispace0),
            predicate_expr,
        ))(input)?;
        let mut args = vec![first];
        args.extend(rest);
        (input, args)
    };

    let (input, _) = multispace0(input)?;
    let (input, _) = char(')')(input)?;
    Ok((input, XPathExpr::FunctionCall(name.to_string(), args)))
}

fn string_literal_expr(input: &str) -> IResult<&str, XPathExpr> {
    alt((single_quoted_string, double_quoted_string))(input)
}

fn single_quoted_string(input: &str) -> IResult<&str, XPathExpr> {
    let (input, _) = char('\'')(input)?;
    let (input, content) = nom::bytes::complete::take_while(|c| c != '\'')(input)?;
    let (input, _) = char('\'')(input)?;
    Ok((input, XPathExpr::StringLiteral(content.to_string())))
}

fn double_quoted_string(input: &str) -> IResult<&str, XPathExpr> {
    let (input, _) = char('"')(input)?;
    let (input, content) = nom::bytes::complete::take_while(|c| c != '"')(input)?;
    let (input, _) = char('"')(input)?;
    Ok((input, XPathExpr::StringLiteral(content.to_string())))
}

fn number_literal_expr(input: &str) -> IResult<&str, XPathExpr> {
    // Digits with at most one decimal point (XPath 1.0 Number): a second point is left unread,
    // so `1.2.3` is an error rather than NaN.
    let (input, num_str) = {
        let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let mut end = digits(input);
        if input[end..].starts_with('.') {
            end += 1 + digits(&input[end + 1..]);
        }
        if end == 0 {
            return Err(nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Digit)));
        }
        (&input[end..], &input[..end])
    };

    // Must contain at least one digit (reject standalone "." which is self-axis)
    if !num_str.chars().any(|c| c.is_ascii_digit()) {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Float,
        )));
    }
    // Don't consume if it looks like a name
    if num_str.chars().next().map_or(true, |c| !c.is_ascii_digit() && c != '.') {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Float,
        )));
    }

    // Check for scientific notation suffix
    let (input, num_str) = if input.starts_with('e') || input.starts_with('E') {
        let (rest, exp) = take_while1(|c: char| c.is_ascii_digit() || c == 'e' || c == 'E' || c == '+' || c == '-')(input)?;
        let full = format!("{}{}", num_str, exp);
        (rest, full)
    } else {
        (input, num_str.to_string())
    };

    let num: f64 = num_str.parse().unwrap_or(f64::NAN);
    Ok((input, XPathExpr::NumberLiteral(num)))
}

fn nested_path_expr(input: &str) -> IResult<&str, XPathExpr> {
    // A location path inside a predicate (e.g., @attr, ., ..)
    let (input, path) = location_path(input)?;
    Ok((input, XPathExpr::LocationPath(path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_path() {
        let expr = parse_xpath("/root/child").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                assert!(path.absolute);
                assert_eq!(path.steps.len(), 2);
                assert_eq!(path.steps[0].node_test, NodeTest::Name("root".into()));
                assert_eq!(path.steps[1].node_test, NodeTest::Name("child".into()));
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_descendant() {
        let expr = parse_xpath("//claim").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                assert!(path.absolute);
                // First step is descendant-or-self::node()
                assert_eq!(path.steps[0].axis, Axis::DescendantOrSelf);
                assert_eq!(path.steps[1].node_test, NodeTest::Name("claim".into()));
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_text_node() {
        let expr = parse_xpath("//claim/text()").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                let last = path.steps.last().unwrap();
                assert_eq!(last.node_test, NodeTest::Text);
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_attribute() {
        let expr = parse_xpath("/root/@lang").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                let last = path.steps.last().unwrap();
                assert_eq!(last.axis, Axis::Attribute);
                assert_eq!(last.node_test, NodeTest::Name("lang".into()));
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_wildcard() {
        let expr = parse_xpath("/root/*").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                let last = path.steps.last().unwrap();
                assert_eq!(last.node_test, NodeTest::Wildcard);
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_parent_axis() {
        let expr = parse_xpath("..").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                assert_eq!(path.steps[0].axis, Axis::Parent);
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_explicit_axis() {
        let expr = parse_xpath("ancestor::div").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                assert_eq!(path.steps[0].axis, Axis::Ancestor);
                assert_eq!(path.steps[0].node_test, NodeTest::Name("div".into()));
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_position_predicate() {
        let expr = parse_xpath("//claim[1]").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                let claim_step = &path.steps[1];
                assert_eq!(claim_step.predicates.len(), 1);
                assert_eq!(claim_step.predicates[0], XPathExpr::NumberLiteral(1.0));
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_function_predicate() {
        let expr = parse_xpath("//p[contains(., 'semiconductor')]").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                let p_step = &path.steps[1];
                assert_eq!(p_step.predicates.len(), 1);
                match &p_step.predicates[0] {
                    XPathExpr::FunctionCall(name, args) => {
                        assert_eq!(name, "contains");
                        assert_eq!(args.len(), 2);
                    }
                    other => panic!("Expected FunctionCall, got {:?}", other),
                }
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_attribute_predicate() {
        let expr = parse_xpath("//claim[@type='independent']").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                let claim_step = &path.steps[1];
                assert_eq!(claim_step.predicates.len(), 1);
                match &claim_step.predicates[0] {
                    XPathExpr::BinaryOp(left, BinaryOp::Eq, right) => {
                        // left should be @type location path
                        // right should be 'independent' string
                        match right.as_ref() {
                            XPathExpr::StringLiteral(s) => assert_eq!(s, "independent"),
                            _ => panic!("Expected string literal"),
                        }
                    }
                    other => panic!("Expected BinaryOp, got {:?}", other),
                }
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_position_function_predicate() {
        let expr = parse_xpath("//claim[position()=1]").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                let claim_step = &path.steps[1];
                assert_eq!(claim_step.predicates.len(), 1);
                match &claim_step.predicates[0] {
                    XPathExpr::BinaryOp(left, BinaryOp::Eq, right) => {
                        match left.as_ref() {
                            XPathExpr::FunctionCall(name, _) => assert_eq!(name, "position"),
                            _ => panic!("Expected FunctionCall"),
                        }
                        match right.as_ref() {
                            XPathExpr::NumberLiteral(n) => assert_eq!(*n, 1.0),
                            _ => panic!("Expected NumberLiteral"),
                        }
                    }
                    other => panic!("Expected BinaryOp, got {:?}", other),
                }
            }
            _ => panic!("Expected LocationPath"),
        }
    }

    #[test]
    fn test_multiple_predicates() {
        let expr = parse_xpath("//claim[@type='independent'][1]").unwrap();
        match expr {
            XPathExpr::LocationPath(path) => {
                let claim_step = &path.steps[1];
                assert_eq!(claim_step.predicates.len(), 2);
            }
            _ => panic!("Expected LocationPath"),
        }
    }
}
