use super::ast::Ast;
use crate::adapters::rust::call_model::AnalysisResult;
use crate::adapters::rust::model::{Context, FunctionInfo, ValueSet};
use crate::adapters::rust::resolve;
use std::collections::BTreeMap;

pub(crate) struct Analyzer<'a> {
    pub(crate) context: &'a Context,
    pub(crate) function: &'a FunctionInfo,
    pub(crate) env: BTreeMap<String, ValueSet>,
    pub(crate) result: AnalysisResult,
    pub(crate) record_calls: bool,
}

impl<'a> Analyzer<'a> {
    pub(crate) fn new(
        context: &'a Context,
        function: &'a FunctionInfo,
        record_calls: bool,
    ) -> Self {
        let parameter_names: std::collections::BTreeSet<_> = function
            .parameters
            .iter()
            .map(|parameter| parameter.name.as_str())
            .collect();
        let mut env = BTreeMap::<String, ValueSet>::new();
        for ((closure_id, name), value) in context
            .propagated_captures
            .range((function.id.clone(), String::new())..)
            .take_while(|((id, _), _)| id == &function.id)
        {
            if closure_id == &function.id && !parameter_names.contains(name.as_str()) {
                env.entry(name.clone()).or_default().merge(value);
            }
        }
        for (index, parameter) in function.parameters.iter().enumerate() {
            let mut value = parameter
                .type_text
                .as_deref()
                .map(|text| resolve::value_from_type(context, text, function))
                .unwrap_or_default();
            if parameter.callable_bound {
                value.dynamic_callable = true;
                value.unknown = true;
            }
            if let Some(propagated) = context
                .propagated_parameters
                .get(&(function.id.clone(), index))
            {
                value.merge(propagated);
            }
            env.insert(parameter.name.clone(), value);
        }
        if let Some(self_type) = &function.self_type {
            let value = resolve::value_from_type(context, self_type, function);
            env.entry("self".into()).or_default().merge(&value);
        }
        let mut result = AnalysisResult::default();
        if let Some(return_type) = &function.return_type {
            result
                .return_value
                .merge(&resolve::value_from_type(context, return_type, function));
        }
        Self {
            context,
            function,
            env,
            result,
            record_calls,
        }
    }

    pub(crate) fn run(mut self) -> AnalysisResult {
        let value = self.eval_expr(self.function.body.node());
        self.result.return_value.merge(&value);
        self.result
    }

    pub(crate) fn eval_block(&mut self, block: Ast<'_>) -> ValueSet {
        let mut last = ValueSet::default();
        for statement in block.children() {
            match statement.kind() {
                "let_declaration" => self.eval_local(statement),
                "expression_statement" => {
                    if let Some(expression) = statement.children().next() {
                        let has_semicolon = statement.tokens().any(|token| token.kind() == ";");
                        if expression.kind() == "macro_invocation" {
                            super::expr_eval::statement_macro(self, statement, expression);
                        } else {
                            let value = self.eval_expr(expression);
                            if !has_semicolon {
                                last = value;
                            }
                        }
                    }
                }
                "empty_statement" | "attribute_item" | "label" | "shebang" => {}
                kind if kind.ends_with("_item") || kind.ends_with("_declaration") => {}
                _ => last = self.eval_expr(statement),
            }
        }
        last
    }

    fn eval_local(&mut self, local: Ast<'_>) {
        let mut value = self.eval_optional(local.field("value"));
        if let Some(ty) = local.field("type") {
            value.merge(&resolve::value_from_type(
                self.context,
                &ty.spaced(),
                self.function,
            ));
        }
        if let Some(pattern) = local.field("pattern") {
            self.bind_pattern(pattern, &value);
        }
        self.eval_optional(local.field("alternative"));
    }

    pub(crate) fn bind_pattern(&mut self, pattern: Ast<'_>, value: &ValueSet) {
        match pattern.kind() {
            "identifier" | "shorthand_field_identifier" => {
                self.assign_name(pattern.text(), value);
            }
            "captured_pattern" | "or_pattern" | "slice_pattern" => {
                for child in pattern.children() {
                    self.bind_pattern(child, value);
                }
            }
            "reference_pattern" | "ref_pattern" | "mut_pattern" | "match_pattern" => {
                if let Some(child) = pattern
                    .children()
                    .find(|child| child.kind() != "mutable_specifier")
                {
                    self.bind_pattern(child, value);
                }
            }
            "tuple_pattern" => {
                let elements = pattern.children().count();
                let values = if value.tuple_elements.len() == elements {
                    Some(value.tuple_elements.as_slice())
                } else if value.contained_values.len() == elements {
                    Some(value.contained_values.as_slice())
                } else {
                    value
                        .contained_values
                        .first()
                        .filter(|inner| inner.tuple_elements.len() == elements)
                        .map(|inner| inner.tuple_elements.as_slice())
                };
                for (index, item) in pattern.children().enumerate() {
                    self.bind_pattern(
                        item,
                        values.and_then(|items| items.get(index)).unwrap_or(value),
                    );
                }
            }
            "tuple_struct_pattern" => {
                let inner = value.contained_values.first().unwrap_or(value);
                let fields = || {
                    pattern
                        .children()
                        .filter(|child| child.field_name() != Some("type"))
                };
                let matches = fields().count() == inner.tuple_elements.len();
                for (index, item) in fields().enumerate() {
                    let item_value = if matches {
                        &inner.tuple_elements[index]
                    } else {
                        inner
                    };
                    self.bind_pattern(item, item_value);
                }
            }
            "struct_pattern" => {
                for field in pattern
                    .children()
                    .filter(|child| child.kind() == "field_pattern")
                {
                    if let Some(pattern) = field.field("pattern").or_else(|| field.field("name")) {
                        self.bind_pattern(pattern, value);
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn assign_name(&mut self, name: &str, value: &ValueSet) {
        self.env.entry(name.into()).or_default().merge(value);
    }

    pub(crate) fn eval_optional(&mut self, expression: Option<Ast<'_>>) -> ValueSet {
        expression
            .map(|expression| self.eval_expr(expression))
            .unwrap_or_default()
    }

    pub(crate) fn eval_expr(&mut self, expression: Ast<'_>) -> ValueSet {
        super::expr_eval::evaluate(self, expression)
    }
}
