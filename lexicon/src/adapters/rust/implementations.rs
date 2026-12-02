use super::ast::{Ast, NodeRef};
use super::declarations::{add_node, item_span};
use super::function_index::{self, Registration};
use super::model::{Context, FunctionInfo, MethodInfo, PendingImpl, SourceFile};
use super::paths::span_value;
use super::relationships::define_and_contain;
use super::resolve;
use super::syntax::{normalized_tokens, self_type_name};

pub(crate) fn process(
    context: &mut Context,
    item: Ast<'_>,
    owner: &str,
    module: &str,
    crate_qn: &str,
    source: &SourceFile,
) {
    let Some(implemented_type) = item.field("type") else {
        return;
    };
    let self_type = implemented_type.spaced();
    let type_name = self_type_name(implemented_type);
    let trait_path = item.field("trait").map(normalized_tokens);
    if let Some(trait_path) = &trait_path {
        context.pending_impls.push(PendingImpl {
            owner_id: owner.into(),
            self_type: self_type.clone(),
            trait_path: trait_path.clone(),
            module_qn: module.into(),
            crate_qn: crate_qn.into(),
            expression: format!("impl {trait_path} for {self_type}"),
            span: span_value(item_span(item), &source.relative),
            item: NodeRef::new(&source.syntax, item),
        });
    }
    let suffix = trait_path
        .as_ref()
        .map(|value| format!("::{value}"))
        .unwrap_or_default();
    for method in item.field("body").into_iter().flat_map(Ast::children) {
        if method.kind() != "function_item" {
            continue;
        }
        let (Some(name), Some(body)) = (method.field("name"), method.field("body")) else {
            continue;
        };
        let name = name.text().to_owned();
        let qn = format!("{module}::{type_name}{suffix}::{name}");
        let span = item_span(method);
        let id = add_node(context, "method", &qn, &name, source, span, "impl-method");
        context.symbols.insert(qn.clone(), id.clone());
        context.function_qn_by_id.insert(id.clone(), qn.clone());
        define_and_contain(context, owner, &id, span, &source.relative);
        context.methods.push(MethodInfo {
            id: id.clone(),
            self_type: self_type.clone(),
            trait_path: trait_path.clone(),
            name,
            module_qn: module.into(),
            crate_qn: crate_qn.into(),
            declaration: NodeRef::new(&source.syntax, method),
        });
        function_index::register(
            context,
            Registration {
                id,
                qn,
                module_qn: module,
                crate_qn,
                source_path: &source.relative,
                signature: method,
                body: NodeRef::new(&source.syntax, body),
                self_type: Some(self_type.clone()),
                trait_path: trait_path.clone(),
            },
        );
    }
}

pub(crate) fn finalize(context: &mut Context) {
    for method in std::mem::take(&mut context.methods) {
        let function = context
            .functions
            .get(&method.id)
            .cloned()
            .unwrap_or_else(|| FunctionInfo {
                id: method.id.clone(),
                qn: context
                    .function_qn_by_id
                    .get(&method.id)
                    .cloned()
                    .unwrap_or_default(),
                module_qn: method.module_qn.clone(),
                crate_qn: method.crate_qn.clone(),
                source_path: String::new(),
                body: method.declaration,
                parameters: Vec::new(),
                return_type: None,
                self_type: Some(method.self_type.clone()),
                trait_path: method.trait_path.clone(),
                generic_bounds: Default::default(),
            });
        let type_ids = resolve::resolve_type_ids(context, &method.self_type, &function);
        let trait_ids = method
            .trait_path
            .as_deref()
            .map(|path| resolve::resolve_trait_ids(context, path, &function))
            .unwrap_or_default();
        for type_id in &type_ids {
            context.facts.add_edge(type_id, &method.id, "defines", None);
            context
                .method_index
                .entry((type_id.clone(), method.name.clone()))
                .or_default()
                .push(method.id.clone());
            for trait_id in &trait_ids {
                context
                    .trait_method_index
                    .entry((trait_id.clone(), method.name.clone()))
                    .or_default()
                    .push(method.id.clone());
                let contract_ids = context
                    .trait_method_index
                    .get(&(trait_id.clone(), method.name.clone()))
                    .cloned()
                    .unwrap_or_default();
                for contract_id in contract_ids {
                    if context.trait_method_ids.contains(&contract_id) && contract_id != method.id {
                        context
                            .facts
                            .add_edge(&method.id, &contract_id, "overrides", None);
                    }
                }
            }
        }
        if method.self_type == "Self" {
            for trait_id in trait_ids {
                context
                    .trait_method_index
                    .entry((trait_id, method.name.clone()))
                    .or_default()
                    .push(method.id.clone());
            }
        }
    }
    for values in context
        .method_index
        .values_mut()
        .chain(context.trait_method_index.values_mut())
    {
        values.sort();
        values.dedup();
    }
    let implementations = std::mem::take(&mut context.pending_impls);
    for item in implementations {
        let function = FunctionInfo {
            id: String::new(),
            qn: String::new(),
            module_qn: item.module_qn.clone(),
            crate_qn: item.crate_qn.clone(),
            source_path: String::new(),
            body: item.item,
            parameters: Vec::new(),
            return_type: None,
            self_type: Some(item.self_type.clone()),
            trait_path: Some(item.trait_path.clone()),
            generic_bounds: Default::default(),
        };
        let types = resolve::resolve_type_ids(context, &item.self_type, &function);
        let traits = resolve::resolve_trait_ids(context, &item.trait_path, &function);
        if types.is_empty() || traits.is_empty() {
            context.facts.add_unresolved(
                &item.owner_id,
                "implements",
                &item.expression,
                if resolve::is_external_path(context, &item.trait_path, &function)
                    || !item
                        .trait_path
                        .split('<')
                        .next()
                        .unwrap_or_default()
                        .contains("::")
                {
                    "external-target"
                } else {
                    "missing-target"
                },
                item.span.clone(),
            );
        } else {
            for type_id in &types {
                for trait_id in &traits {
                    context
                        .facts
                        .add_edge(type_id, trait_id, "implements", item.span.clone());
                    context
                        .type_traits
                        .entry(type_id.clone())
                        .or_default()
                        .insert(trait_id.clone());
                }
            }
        }
    }
}
