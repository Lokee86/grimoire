use super::ast::{Ast, NodeRef};
use super::declarations::{item_expression, item_span};
use crate::adapters::rust::dependencies::dependency_attributes;
use crate::adapters::rust::model::{Context, PendingImport};
use crate::adapters::rust::paths::{span_start, span_value};
use crate::adapters::rust::resolve;

struct Binding {
    path: String,
    alias: Option<String>,
    glob: bool,
}

pub(crate) fn record(
    context: &mut Context,
    item: Ast<'_>,
    owner: &str,
    module: &str,
    crate_qn: &str,
    source: &crate::adapters::rust::model::SourceFile,
) {
    let Some(argument) = item.field("argument") else {
        return;
    };
    let span = item_span(item);
    let expression = item_expression(item);
    let start = span_start(span);
    let path = argument.normalized();
    let qn = format!(
        "{module}::use:{}@{}:{}",
        path.trim_start_matches("::"),
        start.0,
        start.1
    );
    let id = context.facts.add_node(
        "rust",
        "import",
        &qn,
        &expression,
        &source.relative,
        &qn,
        None,
        span_value(span, &source.relative),
        Default::default(),
    );
    crate::adapters::rust::relationships::define_and_contain(
        context,
        owner,
        &id,
        span,
        &source.relative,
    );
    context.pending_imports.push(PendingImport {
        owner_id: owner.into(),
        module_qn: module.into(),
        crate_qn: crate_qn.into(),
        item: NodeRef::new(&source.syntax, argument),
        expression,
        span: span_value(span, &source.relative),
    });
}

pub(crate) fn resolve_all(context: &mut Context) {
    let pending = std::mem::take(&mut context.pending_imports);
    let scans: Vec<_> = pending
        .iter()
        .map(|item| {
            let mut bindings = Vec::new();
            flatten(item.item.node(), "", &mut bindings);
            bindings
        })
        .collect();
    for _ in 0..4 {
        let mut changed = false;
        for (item, bindings) in pending.iter().zip(&scans) {
            for binding in bindings {
                changed |= install(context, item, binding, false);
            }
        }
        if !changed {
            break;
        }
    }
    for (item, bindings) in pending.iter().zip(scans) {
        for binding in bindings {
            install(context, item, &binding, true);
        }
    }
}

fn install(context: &mut Context, item: &PendingImport, binding: &Binding, emit: bool) -> bool {
    let builtin = builtin_root(&binding.path);
    let external = !builtin && external_root(context, &binding.path, &item.crate_qn);
    if builtin || external {
        let alias = binding
            .alias
            .clone()
            .unwrap_or_else(|| binding.path.split("::").last().unwrap_or_default().into());
        let scope = context.imports.entry(item.module_qn.clone()).or_default();
        return if builtin {
            scope.builtin_aliases.insert(alias)
        } else {
            scope.external_aliases.insert(alias)
        };
    }
    let targets = resolve::resolve_any_qns(context, &binding.path, &item.module_qn, &item.crate_qn);
    let mut changed = false;
    if binding.glob {
        for target in &targets {
            if context.modules.contains_key(target) {
                changed |= context
                    .imports
                    .entry(item.module_qn.clone())
                    .or_default()
                    .glob_modules
                    .insert(target.clone());
            }
        }
    } else {
        let alias = binding
            .alias
            .clone()
            .unwrap_or_else(|| binding.path.split("::").last().unwrap_or_default().into());
        let scope = context.imports.entry(item.module_qn.clone()).or_default();
        let values = scope.bindings.entry(alias).or_default();
        for target in &targets {
            if !values.contains(target) {
                values.push(target.clone());
                changed = true;
            }
        }
        values.sort();
        values.dedup();
    }
    if emit {
        if targets.is_empty() {
            context.facts.add_unresolved(
                &item.owner_id,
                "imports",
                &item.expression,
                if binding.path.starts_with("crate::")
                    || binding.path.starts_with("self::")
                    || binding.path.starts_with("super::")
                {
                    "dynamic-target"
                } else {
                    "external-target"
                },
                item.span.clone(),
            );
        } else {
            for qn in targets {
                if let Some(id) = any_id(context, &qn) {
                    context
                        .facts
                        .add_edge(&item.owner_id, &id, "imports", item.span.clone());
                    if let (Some(source_module), Some(target_module)) = (
                        context.modules.get(&item.module_qn),
                        context.modules.get(&qn),
                    ) {
                        context.facts.add_edge_with_attributes(
                            source_module,
                            target_module,
                            "depends-on",
                            item.span.clone(),
                            dependency_attributes("local", &item.expression, "", false, true),
                        );
                    }
                }
            }
        }
    }
    changed
}

fn flatten(tree: Ast<'_>, prefix: &str, output: &mut Vec<Binding>) {
    match tree.kind() {
        "scoped_use_list" => {
            if let Some(list) = tree.field("list") {
                let prefix = tree.field("path").map_or_else(
                    || prefix.to_owned(),
                    |path| join_path(prefix, &path.normalized()),
                );
                flatten(list, &prefix, output);
            }
        }
        "use_list" => {
            for item in tree.children() {
                flatten(item, prefix, output);
            }
        }
        "use_as_clause" => {
            if let (Some(path), Some(alias)) = (tree.field("path"), tree.field("alias")) {
                output.push(Binding {
                    path: join_path(prefix, &path.normalized()),
                    alias: Some(alias.text().into()),
                    glob: false,
                });
            }
        }
        "use_wildcard" => output.push(Binding {
            path: tree.children().next().map_or_else(
                || prefix.to_owned(),
                |path| join_path(prefix, &path.normalized()),
            ),
            alias: None,
            glob: true,
        }),
        "self" => output.push(Binding {
            path: prefix.into(),
            alias: prefix
                .split("::")
                .last()
                .filter(|part| !part.is_empty())
                .map(str::to_owned),
            glob: false,
        }),
        "identifier" | "scoped_identifier" | "crate" | "super" | "metavariable" => {
            output.push(Binding {
                path: join_path(prefix, &tree.normalized()),
                alias: None,
                glob: false,
            })
        }
        _ => {}
    }
}

fn join_path(prefix: &str, path: &str) -> String {
    let path = path.trim_start_matches("::");
    if prefix.is_empty() {
        path.into()
    } else {
        format!("{prefix}::{path}")
    }
}

fn any_id(context: &Context, qn: &str) -> Option<String> {
    context
        .symbols
        .get(qn)
        .or_else(|| context.modules.get(qn))
        .or_else(|| context.types.get(qn))
        .or_else(|| context.traits.get(qn))
        .or_else(|| context.macros.get(qn))
        .or_else(|| context.constructors.get(qn))
        .cloned()
}

fn builtin_root(path: &str) -> bool {
    matches!(
        path.trim_start_matches("::")
            .split("::")
            .next()
            .unwrap_or_default(),
        "std" | "core" | "alloc" | "proc_macro" | "test"
    )
}

fn external_root(context: &Context, path: &str, crate_qn: &str) -> bool {
    let root = path
        .trim_start_matches("::")
        .split("::")
        .next()
        .unwrap_or_default();
    context
        .crates
        .iter()
        .find(|item| item.qn == crate_qn)
        .is_some_and(|item| item.external_crates.contains(root))
}
