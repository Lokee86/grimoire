use super::ast::{Ast, NodeRef};
use super::declarations::{add_node, item_expression, item_span, value_type};
use super::function_index::{self, Registration};
use super::model::{Context, MethodInfo, SourceFile};
use super::paths::span_value;
use super::relationships::define_and_contain;

pub(crate) fn trait_decl(
    context: &mut Context,
    item: Ast<'_>,
    owner: &str,
    module: &str,
    crate_qn: &str,
    source: &SourceFile,
) {
    let Some(name) = item.field("name") else {
        return;
    };
    let name = name.text();
    let qn = format!("{module}::{name}");
    let span = item_span(item);
    let id = add_node(context, "trait", &qn, name, source, span, "trait");
    context.symbols.insert(qn.clone(), id.clone());
    context.traits.insert(qn.clone(), id.clone());
    context.trait_qn_by_id.insert(id.clone(), qn.clone());
    define_and_contain(context, owner, &id, span, &source.relative);
    for method in item.field("body").into_iter().flat_map(Ast::children) {
        if !matches!(method.kind(), "function_item" | "function_signature_item") {
            continue;
        }
        let Some(method_name) = method.field("name") else {
            continue;
        };
        let method_name = method_name.text().to_owned();
        let method_qn = format!("{qn}::{method_name}");
        let span = item_span(method);
        let method_id = add_node(
            context,
            "method",
            &method_qn,
            &method_name,
            source,
            span,
            "trait-method",
        );
        context.symbols.insert(method_qn.clone(), method_id.clone());
        context.trait_method_ids.insert(method_id.clone());
        context
            .trait_method_index
            .entry((id.clone(), method_name.clone()))
            .or_default()
            .push(method_id.clone());
        context
            .function_qn_by_id
            .insert(method_id.clone(), method_qn.clone());
        define_and_contain(context, &id, &method_id, span, &source.relative);
        context.methods.push(MethodInfo {
            id: method_id.clone(),
            self_type: "Self".into(),
            trait_path: Some(qn.clone()),
            name: method_name,
            module_qn: module.into(),
            crate_qn: crate_qn.into(),
            declaration: NodeRef::new(&source.syntax, method),
        });
        if let Some(body) = method.field("body") {
            function_index::register(
                context,
                Registration {
                    id: method_id,
                    qn: method_qn,
                    module_qn: module,
                    crate_qn,
                    source_path: &source.relative,
                    signature: method,
                    body: NodeRef::new(&source.syntax, body),
                    self_type: Some("Self".into()),
                    trait_path: Some(qn.clone()),
                },
            );
        }
    }
}

pub(crate) fn macro_decl(
    context: &mut Context,
    item: Ast<'_>,
    statement: Ast<'_>,
    owner: &str,
    module: &str,
    source: &SourceFile,
) {
    let span = item_span(statement);
    let Some(name) = item.field("name") else {
        if item
            .field("macro")
            .is_some_and(|path| path.normalized() == "thread_local")
            && let Some(tokens) = item.children().find(|node| node.kind() == "token_tree")
        {
            let range = tokens.range();
            if range.len() >= 2
                && let Ok(parsed) = source.syntax.parse_range(range.start + 1..range.end - 1)
            {
                for nested in parsed
                    .root()
                    .children()
                    .filter(|node| node.kind() == "static_item")
                {
                    value_type(context, nested, owner, module, source);
                }
            }
        }
        context.facts.add_unresolved(
            owner,
            "defines",
            &item_expression(statement),
            "generated-target",
            span_value(span, &source.relative),
        );
        return;
    };
    let name = name.text();
    let qn = format!("{module}::{name}");
    let id = add_node(context, "function", &qn, name, source, span, "macro");
    context.macros.insert(qn, id.clone());
    define_and_contain(context, owner, &id, span, &source.relative);
}
