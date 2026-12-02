use super::ast::{Ast, Span};
use super::semantic_actions::{actions_for_block, actions_for_expr, is_err_expression};
use super::semantic_facts::is_err_pattern;

pub(crate) struct FlowEvidence {
    pub(crate) handler_span: Span,
    pub(crate) flow: &'static str,
    pub(crate) evidence_span: Span,
}
pub(crate) fn collect(root: Ast<'_>) -> Vec<FlowEvidence> {
    let mut flows = Vec::new();
    visit(root, &mut flows);
    flows
}
fn expr(node: Ast<'_>) -> Ast<'_> {
    if node.kind() == "expression_statement" {
        node.children().next().unwrap_or(node)
    } else {
        node
    }
}
fn visit(node: Ast<'_>, flows: &mut Vec<FlowEvidence>) {
    for child in node.children() {
        visit(child, flows);
    }
    if node.kind() != "block" {
        return;
    }
    let statements: Vec<_> = node.children().collect();
    for pair in statements.windows(2) {
        let current = expr(pair[0]);
        let following = expr(pair[1]);
        let flow = match following.kind() {
            "return_expression" => {
                if following.children().next().is_some_and(is_err_expression) {
                    "enclosing-propagation"
                } else {
                    "fallback"
                }
            }
            "try_expression" => "enclosing-propagation",
            "let_declaration" => "continuation",
            kind if kind.ends_with("_expression") || kind == "call_expression" => "continuation",
            _ => continue,
        };
        let evidence_span = following.span();
        if current.kind() == "match_expression" {
            if let Some(body) = current.field("body") {
                for arm in body.children().filter(|n| n.kind() == "match_arm") {
                    if let (Some(pattern), Some(value)) = (arm.field("pattern"), arm.field("value"))
                        && is_err_pattern(pattern)
                        && actions_for_expr(value).is_empty()
                    {
                        flows.push(FlowEvidence {
                            handler_span: arm.span(),
                            flow,
                            evidence_span,
                        });
                    }
                }
            }
        } else if current.kind() == "if_expression"
            && let (Some(condition), Some(body)) =
                (current.field("condition"), current.field("consequence"))
            && condition.kind() == "let_condition"
            && condition.field("pattern").is_some_and(is_err_pattern)
            && actions_for_block(body).is_empty()
        {
            flows.push(FlowEvidence {
                handler_span: body.span(),
                flow,
                evidence_span,
            });
        }
    }
}
