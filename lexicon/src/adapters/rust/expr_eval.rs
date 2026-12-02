use super::ast::Ast;
use super::flow::Analyzer;
use super::model::ValueSet;
use super::{call_resolution, expr_calls, expr_values, resolve};

pub(crate) fn statement_macro(
    analyzer: &mut Analyzer<'_>,
    statement: Ast<'_>,
    invocation: Ast<'_>,
) {
    if analyzer.record_calls
        && let Some(path) = invocation.field("macro")
    {
        let resolution =
            call_resolution::macro_call(analyzer.context, analyzer.function, &path.normalized());
        expr_calls::record(analyzer, statement, resolution);
    }
}

pub(crate) fn evaluate(analyzer: &mut Analyzer<'_>, expression: Ast<'_>) -> ValueSet {
    match expression.kind() {
        "identifier" | "scoped_identifier" | "generic_function" | "self" => {
            expr_calls::path_value(analyzer, expression)
        }
        "call_expression" => expr_calls::call(analyzer, expression),
        "closure_expression" => expr_calls::closure_value(analyzer, expression),
        "block" => analyzer.eval_block(expression),
        "async_block" | "unsafe_block" | "const_block" | "gen_block" => {
            analyzer.eval_optional(expression.children().find(|child| child.kind() == "block"))
        }
        "parenthesized_expression" | "try_expression" | "await_expression" | "unary_expression" => {
            analyzer.eval_optional(expression.children().next())
        }
        "reference_expression" => analyzer.eval_optional(expression.field("value")),
        "type_cast_expression" => {
            analyzer.eval_optional(expression.field("value"));
            expression
                .field("type")
                .map(|ty| {
                    resolve::value_from_type(analyzer.context, &ty.spaced(), analyzer.function)
                })
                .unwrap_or_default()
        }
        "struct_expression" => expr_values::structure(analyzer, expression),
        "field_expression" => expr_values::field(analyzer, expression),
        "assignment_expression" => expr_values::assignment(analyzer, expression),
        "return_expression" => {
            let result = analyzer.eval_optional(expression.children().next());
            analyzer.result.return_value.merge(&result);
            result
        }
        "if_expression" => expr_values::conditional(analyzer, expression),
        "match_expression" => expr_values::match_expr(analyzer, expression),
        "loop_expression" => analyzer.eval_optional(expression.field("body")),
        "while_expression" => {
            analyzer.eval_optional(expression.field("condition"));
            analyzer.eval_optional(expression.field("body"))
        }
        "for_expression" => {
            let iter = analyzer.eval_optional(expression.field("value"));
            if let Some(pattern) = expression.field("pattern") {
                analyzer.bind_pattern(pattern, iter.contained_values.first().unwrap_or(&iter));
            }
            analyzer.eval_optional(expression.field("body"))
        }
        "macro_invocation" => expr_values::macro_call(analyzer, expression),
        "binary_expression" | "compound_assignment_expr" => {
            let mut result = analyzer.eval_optional(expression.field("left"));
            result.merge(&analyzer.eval_optional(expression.field("right")));
            if expression.field("operator").is_some_and(|operator| {
                matches!(
                    operator.kind(),
                    "==" | "<" | "<=" | "!=" | ">=" | ">" | "&&" | "||"
                )
            }) {
                return builtin();
            }
            result
        }
        "index_expression" => {
            let mut parts = expression.children();
            let base = analyzer.eval_optional(parts.next());
            analyzer.eval_optional(parts.next());
            base.contained_values
                .first()
                .cloned()
                .unwrap_or_else(|| ValueSet {
                    types: base.contained_types.clone(),
                    builtin: base.builtin,
                    external: base.external,
                    unknown: base.contained_types.is_empty() && !base.builtin && !base.external,
                    ..ValueSet::default()
                })
        }
        "array_expression" => {
            if let Some(length) = expression.field("length") {
                let item = analyzer.eval_optional(expression.children().next());
                analyzer.eval_expr(length);
                ValueSet {
                    contained_types: item.types.union(&item.contained_types).cloned().collect(),
                    contained_values: vec![item],
                    ..builtin()
                }
            } else {
                expr_values::contained(analyzer, expression.children())
            }
        }
        "tuple_expression" => expr_values::tuple(analyzer, expression.children()),
        "let_condition" => {
            let item = analyzer.eval_optional(expression.field("value"));
            if let Some(pattern) = expression.field("pattern") {
                analyzer.bind_pattern(pattern, &item);
            }
            builtin()
        }
        "let_chain" | "range_expression" => {
            for child in expression.children() {
                analyzer.eval_expr(child);
            }
            builtin()
        }
        "break_expression" | "yield_expression" => {
            analyzer.eval_optional(expression.children().find(|child| child.kind() != "label"))
        }
        "unit_expression" | "continue_expression" | "_" => builtin(),
        kind if kind.ends_with("_literal") => builtin(),
        _ => ValueSet {
            unknown: true,
            ..ValueSet::default()
        },
    }
}

fn builtin() -> ValueSet {
    ValueSet {
        builtin: true,
        ..ValueSet::default()
    }
}
