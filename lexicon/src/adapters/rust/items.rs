use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::ast::Ast;
use super::declarations::{self, item_expression, item_span, leading_attributes};
use super::model::{Context, CrateContext, SourceFile};
use super::paths::{resolve_module_file, span_value};
use super::relationships::define_and_contain;
use super::{declaration_special, extractor, implementations, imports};

pub(crate) struct ModuleScope<'a> {
    source: &'a SourceFile,
    crate_context: &'a CrateContext,
    directory: PathBuf,
    path_base: PathBuf,
}

impl<'a> ModuleScope<'a> {
    pub(crate) fn for_file(
        source: &'a SourceFile,
        crate_context: &'a CrateContext,
        directory_is_parent: bool,
    ) -> Self {
        let parent = source.path.parent().unwrap_or_else(|| Path::new(""));
        let stem = source.path.file_stem().and_then(|value| value.to_str());
        let directory = match stem {
            Some(stem) if !directory_is_parent && !matches!(stem, "lib" | "main" | "mod") => {
                parent.join(stem)
            }
            _ => parent.to_path_buf(),
        };
        Self {
            source,
            crate_context,
            directory,
            path_base: parent.to_path_buf(),
        }
    }

    fn inline(&self, name: &str, path_override: Option<&str>) -> Self {
        let directory = path_override.map_or_else(
            || self.directory.join(name),
            |path| {
                let directory = self.path_base.join(path);
                directory.canonicalize().unwrap_or(directory)
            },
        );
        Self {
            source: self.source,
            crate_context: self.crate_context,
            path_base: directory.clone(),
            directory,
        }
    }

    fn resolve_external(
        &self,
        context: &Context,
        name: &str,
        path_override: Option<&str>,
    ) -> Option<PathBuf> {
        if let Some(path) = path_override {
            let candidate = self.path_base.join(path);
            if context.sources.contains_key(&candidate) {
                return Some(candidate);
            }
            let canonical = candidate.canonicalize().ok()?;
            return context
                .sources
                .contains_key(&canonical)
                .then_some(canonical);
        }
        let candidates = [
            self.directory.join(format!("{name}.rs")),
            self.directory.join(name).join("mod.rs"),
        ];
        candidates
            .into_iter()
            .find(|candidate| context.sources.contains_key(candidate))
            .or_else(|| {
                (self.directory != self.path_base)
                    .then(|| resolve_module_file(&context.sources, &self.source.path, name))
                    .flatten()
            })
    }
}

pub(crate) fn process_items(
    context: &mut Context,
    container: Ast<'_>,
    owner: &str,
    module: &str,
    scope: &ModuleScope<'_>,
    active: &mut HashSet<PathBuf>,
) {
    let source = scope.source;
    let crate_context = scope.crate_context;
    for item in container.children() {
        match item.kind() {
            "mod_item" => module_item(context, item, owner, module, scope, active),
            "struct_item" => declarations::structure(context, item, owner, module, source),
            "enum_item" => declarations::enumeration(context, item, owner, module, source),
            "type_item" => declarations::alias(context, item, owner, module, source),
            "const_item" | "static_item" => {
                declarations::value_type(context, item, owner, module, source)
            }
            "trait_item" => declaration_special::trait_decl(
                context,
                item,
                owner,
                module,
                &crate_context.qn,
                source,
            ),
            "function_item" => {
                declarations::function(context, item, owner, module, &crate_context.qn, source)
            }
            "impl_item" => {
                implementations::process(context, item, owner, module, &crate_context.qn, source)
            }
            "use_declaration" => {
                imports::record(context, item, owner, module, &crate_context.qn, source)
            }
            "macro_definition" | "macro_invocation" => {
                declaration_special::macro_decl(context, item, item, owner, module, source);
            }
            "expression_statement" => {
                if let Some(mac) = item
                    .children()
                    .find(|node| node.kind() == "macro_invocation")
                {
                    declaration_special::macro_decl(context, mac, item, owner, module, source);
                }
            }
            "extern_crate_declaration" => context.facts.add_unresolved(
                owner,
                "imports",
                &item_expression(item),
                "external-target",
                span_value(item_span(item), &source.relative),
            ),
            _ => {}
        }
    }
}

fn module_item(
    context: &mut Context,
    item: Ast<'_>,
    owner: &str,
    module: &str,
    scope: &ModuleScope<'_>,
    active: &mut HashSet<PathBuf>,
) {
    let source = scope.source;
    let Some(name) = item.field("name") else {
        return;
    };
    let name = name.text();
    let child_qn = format!("{module}::{name}");
    let span = item_span(item);
    let id = declarations::add_node(context, "module", &child_qn, name, source, span, "module");
    context.modules.insert(child_qn.clone(), id.clone());
    define_and_contain(context, owner, &id, span, &source.relative);
    let file_name = name.trim_start_matches("r#");
    let path_override = module_path_override(item);
    if let Some(nested) = item.field("body") {
        let nested_scope = scope.inline(file_name, path_override.as_deref());
        process_items(context, nested, &id, &child_qn, &nested_scope, active);
    } else if let Some(path) = scope.resolve_external(context, file_name, path_override.as_deref())
    {
        extractor::process_file(
            context,
            &path,
            &id,
            &child_qn,
            scope.crate_context,
            path_override.is_some(),
            active,
        );
    } else {
        context.facts.add_unresolved(
            owner,
            "contains",
            &format!("mod {name}"),
            "missing-target",
            span_value(span, &source.relative),
        );
    }
}

fn module_path_override(item: Ast<'_>) -> Option<String> {
    leading_attributes(item)
        .filter(|node| node.kind() == "attribute_item")
        .filter_map(|node| node.children().find(|child| child.kind() == "attribute"))
        .find_map(|attribute| {
            let name = attribute.children().next()?;
            if name.text() != "path" {
                return None;
            }
            let value = attribute.field("value")?;
            match value.kind() {
                "string_literal" => serde_json::from_str(value.text()).ok(),
                "raw_string_literal" => value
                    .children()
                    .find(|node| node.kind() == "string_content")
                    .map(|node| node.text().into()),
                _ => None,
            }
        })
}
