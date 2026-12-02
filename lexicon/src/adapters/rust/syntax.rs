use std::collections::BTreeMap;

use super::ast::Ast;
use super::model::ParameterInfo;

pub(crate) fn normalized_tokens(value: Ast<'_>) -> String {
    value.normalized()
}

pub(crate) fn type_tokens(value: Ast<'_>) -> String {
    value.spaced()
}

pub(crate) fn pattern_name(pattern: Ast<'_>) -> Option<String> {
    match pattern.kind() {
        "identifier" | "shorthand_field_identifier" | "self" => Some(pattern.text().into()),
        "parameter" => pattern.field("pattern").and_then(pattern_name),
        "mut_pattern" | "ref_pattern" | "reference_pattern" | "captured_pattern" => {
            pattern.children().find_map(pattern_name)
        }
        _ => None,
    }
}

pub(crate) fn signature_parameters(signature: Ast<'_>) -> Vec<ParameterInfo> {
    signature
        .field("parameters")
        .into_iter()
        .flat_map(Ast::children)
        .filter_map(|parameter| match parameter.kind() {
            "self_parameter" => Some(receiver()),
            "parameter"
                if parameter
                    .field("pattern")
                    .is_some_and(|node| node.kind() == "self") =>
            {
                Some(receiver())
            }
            "parameter" => Some(parameter_info(parameter)),
            _ => None,
        })
        .collect()
}

pub(crate) fn closure_parameters(closure: Ast<'_>) -> Vec<ParameterInfo> {
    closure
        .field("parameters")
        .into_iter()
        .flat_map(Ast::tokens)
        .filter(|parameter| !matches!(parameter.kind(), "|" | "," | "attribute_item"))
        .map(parameter_info)
        .collect()
}

fn receiver() -> ParameterInfo {
    ParameterInfo {
        name: "self".into(),
        type_text: Some("Self".into()),
        callable_bound: false,
    }
}

fn parameter_info(parameter: Ast<'_>) -> ParameterInfo {
    let type_node = parameter.field("type");
    let type_text = type_node.map(type_tokens);
    ParameterInfo {
        name: pattern_name(parameter).unwrap_or_else(|| "_".into()),
        callable_bound: type_node.is_some_and(|node| is_callable_type(&node.normalized())),
        type_text,
    }
}

pub(crate) fn return_type(signature: Ast<'_>) -> Option<String> {
    signature.field("return_type").map(type_tokens)
}

pub(crate) fn generic_bounds(signature: Ast<'_>) -> BTreeMap<String, Vec<String>> {
    let mut result = BTreeMap::<String, Vec<String>>::new();
    let parameters = signature
        .field("type_parameters")
        .into_iter()
        .flat_map(Ast::children)
        .filter_map(|node| match node.kind() {
            "constrained_type_parameter" => Some(node),
            "optional_type_parameter" => node
                .field("name")
                .filter(|name| name.kind() == "constrained_type_parameter"),
            _ => None,
        });
    let predicates = signature
        .children()
        .find(|node| node.kind() == "where_clause")
        .into_iter()
        .flat_map(Ast::children)
        .filter(|node| node.kind() == "where_predicate");
    for entry in parameters.chain(predicates) {
        let Some(name) = entry.field("name").or_else(|| entry.field("left")) else {
            continue;
        };
        let Some(bounds) = entry.field("bounds") else {
            continue;
        };
        let paths: Vec<_> = bounds.children().filter_map(bound_path).collect();
        if !paths.is_empty() {
            result.entry(name.normalized()).or_default().extend(paths);
        }
    }
    result
}

fn bound_path(bound: Ast<'_>) -> Option<String> {
    match bound.kind() {
        "lifetime" | "use_bounds" => None,
        "higher_ranked_trait_bound" | "removed_trait_bound" => bound
            .field("type")
            .or_else(|| bound.children().last())
            .and_then(bound_path),
        _ => Some(bound.normalized()),
    }
}

pub(crate) fn is_callable_type(text: &str) -> bool {
    text.starts_with("fn(")
        || text.contains("Fn(")
        || text.contains("FnMut(")
        || text.contains("FnOnce(")
}

pub(crate) fn self_type_name(value: Ast<'_>) -> String {
    match value.kind() {
        "type_identifier" | "primitive_type" => value.text().into(),
        "scoped_type_identifier" => value
            .field("name")
            .map_or_else(|| "impl".into(), |node| node.text().into()),
        "reference_type" | "generic_type" => value
            .field("type")
            .map_or_else(|| "impl".into(), self_type_name),
        _ => "impl".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{closure_parameters, generic_bounds, signature_parameters};
    use crate::adapters::rust::ast::{Ast, ParsedSource};

    fn parse(source: &str) -> ParsedSource {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error());
        ParsedSource::new(source.into(), tree)
    }

    #[test]
    fn wildcard_parameters_keep_callback_positions() {
        let parsed = parse("fn run() { let callback = |_, callback: fn(), _| callback(); }");
        let closure = parsed
            .root()
            .children()
            .next()
            .unwrap()
            .field("body")
            .into_iter()
            .flat_map(Ast::children)
            .next()
            .unwrap()
            .field("value")
            .unwrap();
        let parameters = closure_parameters(closure);
        assert_eq!(
            parameters
                .iter()
                .map(|param| param.name.as_str())
                .collect::<Vec<_>>(),
            ["_", "callback", "_"]
        );
        assert!(parameters[1].callable_bound);
    }

    #[test]
    fn reads_receiver_and_combines_generic_bounds() {
        let parsed = parse(
            "impl Example { fn run<T: Initial>(self: Box<Self>, callback: T) where T: for<'a> Fn(&'a str) {} }",
        );
        let method = parsed
            .root()
            .children()
            .next()
            .unwrap()
            .field("body")
            .into_iter()
            .flat_map(Ast::children)
            .next()
            .unwrap();
        let parameters = signature_parameters(method);
        assert_eq!(parameters[0].type_text.as_deref(), Some("Self"));
        assert_eq!(parameters[1].type_text.as_deref(), Some("T"));
        assert_eq!(
            generic_bounds(method),
            BTreeMap::from([("T".into(), vec!["Initial".into(), "Fn(&'astr)".into()])])
        );
    }
}
