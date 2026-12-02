use super::ast::{Ast, Span};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ErrorAction {
    Propagate,
    Record,
    Recover,
}
impl ErrorAction {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Propagate => "propagate",
            Self::Record => "record",
            Self::Recover => "recover",
        }
    }
}
#[derive(Default)]
struct ActionCollector {
    actions: BTreeMap<ErrorAction, Span>,
}
impl ActionCollector {
    fn record(&mut self, action: ErrorAction, span: Span) {
        self.actions.entry(action).or_insert(span);
    }
    fn visit(&mut self, node: Ast<'_>) {
        match node.kind() {
            "closure_expression" | "match_expression" | "if_expression" | "function_item"
            | "struct_item" | "impl_item" => return,
            "try_expression" => {
                self.record(ErrorAction::Propagate, node.span());
                return;
            }
            "return_expression" => {
                if let Some(value) = node.children().next() {
                    self.record(
                        if is_err_expression(value) {
                            ErrorAction::Propagate
                        } else {
                            ErrorAction::Recover
                        },
                        node.span(),
                    );
                }
                return;
            }
            "call_expression" => {
                let target = node.field("function").map(|n| {
                    if n.kind() == "field_expression" {
                        n.field("field").map(|f| f.text()).unwrap_or("")
                    } else {
                        n.text().rsplit("::").next().unwrap_or("")
                    }
                });
                let action = if target == Some("Err") {
                    ErrorAction::Propagate
                } else if target.is_some_and(is_recording_target) {
                    ErrorAction::Record
                } else {
                    ErrorAction::Recover
                };
                self.record(action, node.span());
            }
            "assignment_expression" | "break_expression" | "continue_expression" => {
                self.record(ErrorAction::Recover, node.span())
            }
            "macro_invocation" => {
                let name = node
                    .field("macro")
                    .or_else(|| node.children().next())
                    .map(|n| n.text().rsplit("::").next().unwrap_or(""));
                if name.is_some_and(is_recording_target) {
                    self.record(ErrorAction::Record, node.span());
                }
                return;
            }
            _ => {}
        }
        for child in node.children() {
            self.visit(child);
        }
    }
}
pub(crate) fn is_err_expression(node: Ast<'_>) -> bool {
    if node.kind() == "parenthesized_expression" {
        return node.children().next().is_some_and(is_err_expression);
    }
    node.kind() == "call_expression"
        && node
            .field("function")
            .is_some_and(|n| n.text().rsplit("::").next() == Some("Err"))
}
fn is_recording_target(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "error"
            | "warn"
            | "log"
            | "report_error"
            | "capture_error"
            | "capture_exception"
            | "eprintln"
    )
}
pub(crate) fn actions_for_expr(node: Ast<'_>) -> Vec<(ErrorAction, Span)> {
    let mut c = ActionCollector::default();
    c.visit(node);
    c.actions.into_iter().collect()
}
pub(crate) fn actions_for_block(node: Ast<'_>) -> Vec<(ErrorAction, Span)> {
    actions_for_expr(node)
}
