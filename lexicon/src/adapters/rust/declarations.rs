use std::collections::BTreeMap;

use serde_json::Value;

use super::ast::{Ast, NodeRef, Span};
use super::function_index::{self, Registration};
use super::model::{Context, FieldInfo, SourceFile};
use super::paths::span_value;
use super::relationships::define_and_contain;
use super::syntax::type_tokens;

pub(crate) fn structure(
    context: &mut Context,
    item: Ast<'_>,
    owner: &str,
    module: &str,
    source: &SourceFile,
) {
    let Some(name) = item.field("name") else {
        return;
    };
    let name = name.text();
    let qn = format!("{module}::{name}");
    let span = item_span(item);
    let id = add_node(context, "type", &qn, name, source, span, "struct");
    register_type(context, &qn, &id);
    define_and_contain(context, owner, &id, span, &source.relative);
    let Some(body) = item.field("body") else {
        return;
    };
    let tuple = body.kind() == "ordered_field_declaration_list";
    let mut position = 0;
    for child in body.children() {
        let (field_name, field_type, field_span) = if tuple {
            if matches!(child.kind(), "visibility_modifier" | "attribute_item") {
                continue;
            }
            let name = position.to_string();
            position += 1;
            let mut span = child.span();
            if let Some(visibility) = child
                .previous_named_sibling()
                .filter(|node| node.kind() == "visibility_modifier")
            {
                span.start = item_span(visibility).start;
            } else {
                span = item_span(child);
            }
            (name, child, span)
        } else {
            let (Some(name), Some(field_type)) = (child.field("name"), child.field("type")) else {
                continue;
            };
            (name.text().into(), field_type, item_span(child))
        };
        context.fields.insert(
            (qn.clone(), field_name.clone()),
            FieldInfo {
                type_text: type_tokens(field_type),
            },
        );
        let field_qn = format!("{qn}::{field_name}");
        let field_id = add_node(
            context,
            "field",
            &field_qn,
            &field_name,
            source,
            field_span,
            "field",
        );
        context
            .field_ids
            .insert((qn.clone(), field_name), field_id.clone());
        define_and_contain(context, &id, &field_id, field_span, &source.relative);
    }
    if tuple {
        let constructor_qn = format!("{qn}::constructor");
        let constructor = add_node(
            context,
            "function",
            &constructor_qn,
            name,
            source,
            span,
            "tuple-struct-constructor",
        );
        context.constructors.insert(qn.clone(), constructor.clone());
        context.constructor_types.insert(constructor, qn);
    }
}

pub(crate) fn enumeration(
    context: &mut Context,
    item: Ast<'_>,
    owner: &str,
    module: &str,
    source: &SourceFile,
) {
    let Some(name) = item.field("name") else {
        return;
    };
    let name = name.text();
    let qn = format!("{module}::{name}");
    let span = item_span(item);
    let id = add_node(context, "type", &qn, name, source, span, "enum");
    register_type(context, &qn, &id);
    define_and_contain(context, owner, &id, span, &source.relative);
    for variant in item.field("body").into_iter().flat_map(Ast::children) {
        let Some(variant_name) = variant.field("name") else {
            continue;
        };
        let variant_name = variant_name.text();
        let variant_qn = format!("{qn}::{variant_name}");
        let span = item_span(variant);
        let variant_id = add_node(
            context,
            "function",
            &variant_qn,
            variant_name,
            source,
            span,
            "enum-variant",
        );
        context.constructors.insert(variant_qn, variant_id.clone());
        context
            .constructor_types
            .insert(variant_id.clone(), qn.clone());
        define_and_contain(context, &id, &variant_id, span, &source.relative);
    }
}

pub(crate) fn value_type(
    context: &mut Context,
    item: Ast<'_>,
    owner: &str,
    module: &str,
    source: &SourceFile,
) {
    let (Some(name), Some(value_type)) = (item.field("name"), item.field("type")) else {
        return;
    };
    let name_text = name.text();
    let qn = format!("{module}::{name_text}");
    let span = name.span();
    let id = add_node(
        context, "constant", &qn, name_text, source, span, "constant",
    );
    context.symbols.insert(qn.clone(), id.clone());
    define_and_contain(context, owner, &id, span, &source.relative);
    context.value_types.insert(qn, type_tokens(value_type));
}

pub(crate) fn alias(
    context: &mut Context,
    item: Ast<'_>,
    owner: &str,
    module: &str,
    source: &SourceFile,
) {
    let (Some(name), Some(value_type)) = (item.field("name"), item.field("type")) else {
        return;
    };
    let name = name.text();
    let qn = format!("{module}::{name}");
    let span = item_span(item);
    let id = add_node(context, "type", &qn, name, source, span, "type-alias");
    context.symbols.insert(qn.clone(), id.clone());
    context.type_aliases.insert(qn, type_tokens(value_type));
    define_and_contain(context, owner, &id, span, &source.relative);
}

pub(crate) fn function(
    context: &mut Context,
    item: Ast<'_>,
    owner: &str,
    module: &str,
    crate_qn: &str,
    source: &SourceFile,
) {
    let (Some(name), Some(body)) = (item.field("name"), item.field("body")) else {
        return;
    };
    let name = name.text();
    let qn = format!("{module}::{name}");
    let span = item_span(item);
    let id = add_node(context, "function", &qn, name, source, span, "function");
    context.symbols.insert(qn.clone(), id.clone());
    define_and_contain(context, owner, &id, span, &source.relative);
    function_index::register(
        context,
        Registration {
            id,
            qn,
            module_qn: module,
            crate_qn,
            source_path: &source.relative,
            signature: item,
            body: NodeRef::new(&source.syntax, body),
            self_type: None,
            trait_path: None,
        },
    );
}

fn register_type(context: &mut Context, qn: &str, id: &str) {
    context.symbols.insert(qn.into(), id.into());
    context.types.insert(qn.into(), id.into());
    context.type_qn_by_id.insert(id.into(), qn.into());
}

pub(crate) fn item_span(item: Ast<'_>) -> Span {
    let mut span = item.span();
    for node in leading_attributes(item) {
        span.start = node.span().start;
    }
    span
}

pub(crate) fn item_expression(item: Ast<'_>) -> String {
    let mut attributes: Vec<_> = leading_attributes(item)
        .filter_map(|node| match node.kind() {
            "attribute_item" => Some(node.spaced()),
            "line_comment" => node
                .text()
                .strip_prefix("///")
                .map(|doc| format!("# [doc = {:?}]", doc.trim_end_matches(['\r', '\n']))),
            "block_comment" => node
                .text()
                .strip_prefix("/**")
                .and_then(|doc| doc.strip_suffix("*/"))
                .map(|doc| format!("# [doc = {doc:?}]")),
            _ => None,
        })
        .collect();
    attributes.reverse();
    attributes.push(item.spaced());
    attributes.join(" ")
}

pub(crate) fn leading_attributes(item: Ast<'_>) -> impl Iterator<Item = Ast<'_>> {
    std::iter::successors(item.previous_named_sibling(), |node| {
        node.previous_named_sibling()
    })
    .take_while(|node| {
        matches!(
            node.kind(),
            "attribute_item" | "line_comment" | "block_comment"
        )
    })
    .filter(|node| match node.kind() {
        "attribute_item" => true,
        "line_comment" => node.text().starts_with("///") && !node.text().starts_with("////"),
        "block_comment" => {
            node.text().starts_with("/**")
                && !node.text().starts_with("/***")
                && node.text() != "/**/"
        }
        _ => false,
    })
}

pub(crate) fn add_node(
    context: &mut Context,
    kind: &str,
    qn: &str,
    name: &str,
    source: &SourceFile,
    span: Span,
    language_kind: &str,
) -> String {
    let mut attributes = BTreeMap::new();
    attributes.insert("language_kind".into(), Value::String(language_kind.into()));
    context.facts.add_node(
        "rust",
        kind,
        qn,
        name,
        &source.relative,
        qn,
        None,
        span_value(span, &source.relative),
        attributes,
    )
}
