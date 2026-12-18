//! XPath 1.0 evaluation engine.
//!
//! Parses XPath expressions into an AST, then evaluates them against an
//! [`XmlIndex`] using array operations instead of pointer-chasing through a DOM.
//! All 13 XPath axes are supported, along with predicates, functions, and operators.

pub(crate) mod analyze;
pub mod ast;
pub(crate) mod eval;
pub(crate) mod parser;
pub(crate) mod simd_pred;

// Public types and functions
pub use ast::XPathExpr;
pub use eval::{eval_standalone_expr, extract_text, node_string_value, StandaloneResult, XPathNode, XPathResult};

// Internal functions used by lib.rs and CLI
// Used internally and by conformance tests
#[doc(hidden)]
pub use eval::{evaluate, evaluate_from_context};
pub(crate) use eval::{eval_text, eval_expr_with_doc, eval_expr_with_context, eval_xpath, eval_xpath_from, into_node_set};
#[doc(hidden)]
pub use parser::parse_xpath;

use crate::error::Result;
use crate::index::XmlIndex;

/// Compiled XPath expression — reusable across documents.
///
/// Compile once, evaluate many times. Avoids re-parsing the expression string
/// on each call. Use this for batch processing or repeated queries.
///
/// ```rust
/// let compiled = simdxml::CompiledXPath::compile("//claim").unwrap();
/// let xml = b"<r><claim>A</claim><claim>B</claim></r>";
/// let index = simdxml::parse(xml).unwrap();
/// let results = compiled.eval_text(&index).unwrap();
/// assert_eq!(results, vec!["A", "B"]);
/// ```
pub struct CompiledXPath {
    expr: XPathExpr,
}

impl CompiledXPath {
    /// Compile an XPath expression: a path, or any XPath 1.0 expression, operators included
    /// (`count(//entry) > 1`), which [`eval_value`](Self::eval_value) evaluates.
    pub fn compile(xpath: &str) -> Result<Self> {
        // Paths as parse_xpath reads them, as before; the full grammar for what it does not take.
        // When neither takes it, the path parser's error says where it stopped, unless the full
        // grammar found an unknown function (`foo(//a) > 1`).
        let expr = parse_xpath(xpath).or_else(|path_error| {
            parser::parse_xpath_predicate_expr(xpath).map_err(|error| {
                if error.to_string().contains("Unknown function") { error } else { path_error }
            })
        })?;
        Ok(Self { expr })
    }

    /// Evaluate and return matching nodes.
    pub fn eval<'a>(&self, index: &'a XmlIndex<'a>) -> Result<Vec<XPathNode>> {
        evaluate(index, &self.expr)
    }

    /// Evaluate with the document root as the context node, whatever the expression's type: a
    /// node-set for a path, a union, a filter or `id()`, else its number, string or boolean.
    pub fn eval_value(&self, index: &XmlIndex) -> Result<XPathResult> {
        eval_xpath(index, &self.expr)
    }

    /// Evaluate with `node` as the context node, as [`eval_value`](Self::eval_value) does from the
    /// root: a relative path starts at `node` (`.//code/@code`), an absolute one at the root, and
    /// `position()` and `last()` are 1.
    pub fn eval_from(&self, index: &XmlIndex, node: XPathNode) -> Result<XPathResult> {
        eval_xpath_from(index, &self.expr, node)
    }

    /// Whether evaluating this reads the child and close-tag indices that
    /// [`XmlIndex::ensure_indices`] builds. Without them it gives the same answer, more slowly.
    pub fn needs_indices(&self) -> bool {
        XmlIndex::needs_indices(&self.expr)
    }

    /// Evaluate and return text content of matching nodes.
    pub fn eval_text<'a>(&self, index: &'a XmlIndex<'a>) -> Result<Vec<&'a str>> {
        eval_text(index, &self.expr)
    }

    /// Analyze this expression for query-driven lazy parsing.
    ///
    /// Returns the set of tag names referenced, or `None` if the query
    /// uses wildcards/node() and requires all tags.
    pub fn interesting_names(&self) -> Option<std::collections::HashSet<String>> {
        match analyze::selectivity(&self.expr) {
            analyze::SelectivityHint::Selective(names) => Some(names),
            analyze::SelectivityHint::NeedsAll => None,
        }
    }

    /// Access the underlying parsed expression.
    pub fn expr(&self) -> &XPathExpr {
        &self.expr
    }
}
