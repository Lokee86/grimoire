use super::call_model::CallEvent;
use super::flow::Analyzer;
use super::model::{Context, FunctionInfo, ValueSet};
use std::collections::{BTreeMap, btree_map::Entry};
use std::thread;

#[derive(Default)]
struct Propagation {
    returns: BTreeMap<String, ValueSet>,
    parameters: BTreeMap<(String, usize), ValueSet>,
    captures: BTreeMap<(String, String), ValueSet>,
}

pub(crate) fn analyze(context: &mut Context) {
    for _ in 0..16 {
        let fragments = scan_functions(context, |context, functions| {
            let mut fragment = Propagation::default();
            for function in functions {
                let result = Analyzer::new(context, function, false).run();
                fragment
                    .returns
                    .insert(function.id.clone(), result.return_value);
                merge_values(&mut fragment.parameters, result.parameter_updates);
                merge_values(&mut fragment.captures, result.capture_updates);
            }
            fragment
        });

        let mut returns = BTreeMap::new();
        let mut changed = false;
        for mut fragment in fragments {
            returns.append(&mut fragment.returns);
            changed |= merge_values(&mut context.propagated_parameters, fragment.parameters);
            changed |= merge_values(&mut context.propagated_captures, fragment.captures);
        }
        if !changed && returns == context.return_values {
            break;
        }
        context.return_values = returns;
    }

    let fragments = scan_functions(context, |context, functions| {
        functions
            .iter()
            .map(|function| {
                let events = Analyzer::new(context, function, true).run().calls;
                (function.id.clone(), events)
            })
            .collect::<Vec<_>>()
    });
    for (owner, events) in fragments.into_iter().flatten() {
        for event in events {
            emit_call(context, &owner, event);
        }
    }
}

fn scan_functions<T: Send>(
    context: &Context,
    scan: impl Fn(&Context, &[&FunctionInfo]) -> T + Sync,
) -> Vec<T> {
    let functions = context.functions.values().collect::<Vec<_>>();
    if functions.is_empty() {
        return Vec::new();
    }
    let workers = context.workers.min(functions.len());
    if workers <= 1 {
        return vec![scan(context, &functions)];
    }
    thread::scope(|scope| {
        let handles = functions
            .chunks(functions.len().div_ceil(workers))
            .map(|chunk| {
                let scan = &scan;
                scope.spawn(move || scan(context, chunk))
            })
            .collect::<Vec<_>>();

        handles
            .into_iter()
            .map(|handle| handle.join().expect("Rust inference worker panicked"))
            .collect()
    })
}

fn merge_values<K: Ord>(output: &mut BTreeMap<K, ValueSet>, values: BTreeMap<K, ValueSet>) -> bool {
    let mut changed = false;
    for (key, value) in values {
        match output.entry(key) {
            Entry::Occupied(mut entry) => changed |= entry.get_mut().merge(&value),
            Entry::Vacant(entry) => {
                entry.insert(value);
                changed = true;
            }
        }
    }
    changed
}

fn emit_call(context: &mut Context, owner: &str, event: CallEvent) {
    if event.resolution.targets.is_empty() {
        context.facts.add_unresolved(
            owner,
            "calls",
            &event.expression,
            event.resolution.reason.unwrap_or("dynamic-target"),
            event.span,
        );
        return;
    }
    let relation = if event.resolution.possible || event.resolution.targets.len() > 1 {
        "possible-calls"
    } else {
        "calls"
    };
    for target in event.resolution.targets {
        context
            .facts
            .add_edge(owner, &target, relation, event.span.clone());
    }
}
