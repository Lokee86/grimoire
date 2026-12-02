use super::ast::Ast;
use super::expr_calls::record;
use super::flow::Analyzer;
use super::model::ValueSet;
use super::{call_resolution, resolve};

pub(crate) fn structure(analyzer: &mut Analyzer<'_>, value: Ast<'_>) -> ValueSet {
    if let Some(body) = value.field("body") {
        for field in body.children() {
            let expression = field.field("value").or_else(|| field.children().next());
            analyzer.eval_optional(expression);
        }
    }
    let mut result = ValueSet::default();
    if let Some(path) = value.field("name") {
        let text = path.normalized();
        result.types.extend(resolve::resolve_type_ids(
            analyzer.context,
            &text,
            analyzer.function,
        ));
        if result.types.is_empty() {
            result.builtin = resolve::is_builtin_path(analyzer.context, &text, analyzer.function);
            result.external = !result.builtin
                && resolve::is_external_path(analyzer.context, &text, analyzer.function);
        }
    }
    result.unknown = result.types.is_empty() && !result.builtin && !result.external;
    result
}

pub(crate) fn field(analyzer: &mut Analyzer<'_>, value: Ast<'_>) -> ValueSet {
    let base = analyzer.eval_optional(value.field("value"));
    let Some(member) = value.field("field") else {
        return ValueSet::default();
    };
    let mut result = ValueSet::default();
    if member.kind() == "integer_literal"
        && let Ok(index) = member.text().parse::<usize>()
        && let Some(element) = base.tuple_elements.get(index)
    {
        result.merge(element);
    }
    for type_id in &base.types {
        let Some(qn) = analyzer.context.type_qn_by_id.get(type_id) else {
            continue;
        };
        if let Some(field) = analyzer
            .context
            .fields
            .get(&(qn.clone(), member.text().to_owned()))
        {
            result.merge(&resolve::value_from_type(
                analyzer.context,
                &field.type_text,
                analyzer.function,
            ));
        }
    }
    if result.types.is_empty()
        && result.traits.is_empty()
        && result.callables.is_empty()
        && (base.builtin || base.external)
    {
        result.builtin = base.builtin;
        result.external = base.external;
    }
    result.unknown = result.types.is_empty()
        && result.traits.is_empty()
        && result.callables.is_empty()
        && !result.builtin
        && !result.external;
    result
}

pub(crate) fn assignment(analyzer: &mut Analyzer<'_>, value: Ast<'_>) -> ValueSet {
    let right = analyzer.eval_optional(value.field("right"));
    if let Some(left) = value.field("left") {
        match left.kind() {
            "identifier" | "self" => analyzer.assign_name(left.text(), &right),
            "scoped_identifier" => {}
            _ => {
                analyzer.eval_expr(left);
            }
        }
    }
    right
}

pub(crate) fn conditional(analyzer: &mut Analyzer<'_>, value: Ast<'_>) -> ValueSet {
    analyzer.eval_optional(value.field("condition"));
    let mut result = analyzer.eval_optional(value.field("consequence"));
    if let Some(alternative) = value.field("alternative") {
        result.merge(&analyzer.eval_optional(alternative.children().next()));
    }
    result
}

pub(crate) fn match_expr(analyzer: &mut Analyzer<'_>, value: Ast<'_>) -> ValueSet {
    let input = analyzer.eval_optional(value.field("value"));
    let mut result = ValueSet::default();
    if let Some(body) = value.field("body") {
        for arm in body.children().filter(|child| child.kind() == "match_arm") {
            if let Some(pattern) = arm.field("pattern") {
                analyzer.bind_pattern(pattern, &input);
                analyzer.eval_optional(pattern.field("condition"));
            }
            result.merge(&analyzer.eval_optional(arm.field("value")));
        }
    }
    result
}

pub(crate) fn macro_call(analyzer: &mut Analyzer<'_>, expression: Ast<'_>) -> ValueSet {
    let Some(path) = expression.field("macro") else {
        return ValueSet::default();
    };
    let name = path.normalized();
    if analyzer.record_calls {
        let resolution = call_resolution::macro_call(analyzer.context, analyzer.function, &name);
        record(analyzer, expression, resolution);
    }
    ValueSet {
        builtin: matches!(
            name.rsplit("::").next().unwrap_or_default(),
            "concat"
                | "env"
                | "format"
                | "format_args"
                | "include_bytes"
                | "include_str"
                | "stringify"
                | "vec"
                | "write"
                | "writeln"
        ),
        ..ValueSet::default()
    }
}

pub(crate) fn contained<'a>(
    analyzer: &mut Analyzer<'_>,
    values: impl Iterator<Item = Ast<'a>>,
) -> ValueSet {
    let mut result = ValueSet {
        builtin: true,
        ..ValueSet::default()
    };
    for value in values {
        let item = analyzer.eval_expr(value);
        result.contained_types.extend(item.types.iter().cloned());
        result
            .contained_types
            .extend(item.contained_types.iter().cloned());
        result.callables.extend(item.callables.iter().cloned());
        result.dynamic_callable |= item.dynamic_callable;
        result.contained_values.push(item);
    }
    result
}

pub(crate) fn tuple<'a>(
    analyzer: &mut Analyzer<'_>,
    values: impl Iterator<Item = Ast<'a>>,
) -> ValueSet {
    let tuple_elements: Vec<_> = values.map(|value| analyzer.eval_expr(value)).collect();
    let mut result = ValueSet {
        tuple_elements: tuple_elements.clone(),
        contained_values: tuple_elements,
        builtin: true,
        ..ValueSet::default()
    };
    for item in &result.tuple_elements {
        result.contained_types.extend(item.types.iter().cloned());
        result
            .contained_types
            .extend(item.contained_types.iter().cloned());
        result.callables.extend(item.callables.iter().cloned());
        result.dynamic_callable |= item.dynamic_callable;
    }
    result
}
