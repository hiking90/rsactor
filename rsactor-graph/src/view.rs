// Copyright 2022 Jeff Kim <hiking90@gmail.com>
// SPDX-License-Identifier: Apache-2.0

//! `--focus`: keep only the neighbourhood of one actor.
//!
//! Unlike the DOT readability options, focus narrows every output format,
//! because the user asked for a smaller scope.

use std::collections::HashMap;

use crate::model::{Node, Output};

/// Keeps the nodes within `depth` edges of the actor named `query`,
/// following edges in both directions. `query` matches an actor's full path
/// or, if unique, its trailing segments (`Router`, `net::Router`); a node id
/// tells apart a lib and a bin actor that share a path. A type-erased handler
/// counts as joined to each of its candidates, which receive what it is sent.
///
/// Only edges the search walked are kept: at least one end must be closer
/// than `depth` to the focused actor. With `depth` 1 that is the edges
/// touching it. Keeping every edge among the kept nodes would also draw how
/// the neighbours talk to each other, which for a hub actor (a database
/// actor everyone asks) is most of the graph again.
pub fn focus(output: Output, query: &str, depth: usize) -> Result<Output, String> {
    let actors = || {
        output.graph.nodes.iter().filter_map(|node| match node {
            Node::Actor(a) => Some((a.id.as_str(), a.path.as_str())),
            Node::ExternalActor(a) => Some((a.id.as_str(), a.path.as_str())),
            _ => None,
        })
    };
    let suffix = format!("::{query}");
    let mut matches: Vec<&str> = actors()
        .filter(|(id, path)| *id == query || *path == query)
        .map(|(id, _)| id)
        .collect();
    if matches.is_empty() {
        matches = actors()
            .filter(|(_, path)| path.ends_with(&suffix))
            .map(|(id, _)| id)
            .collect();
    }
    let start = match matches.as_slice() {
        [only] => only.to_string(),
        [] => return Err(format!("no actor matches `{query}`")),
        several => {
            return Err(format!(
                "`{query}` matches several actors: {}",
                several.join(", ")
            ));
        }
    };

    let edges = output.graph.edges.iter();
    let sent = edges.map(|edge| (edge.from.as_str(), edge.to.as_str()));
    let handled = output.graph.nodes.iter().filter_map(|node| match node {
        Node::Handlers(h) => Some(h.candidates.iter().map(|c| (h.id.as_str(), c.as_str()))),
        _ => None,
    });
    let mut neighbours: HashMap<&str, Vec<&str>> = HashMap::new();
    for (from, to) in sent.chain(handled.flatten()) {
        neighbours.entry(from).or_default().push(to);
        neighbours.entry(to).or_default().push(from);
    }
    let mut distance: HashMap<String, usize> = HashMap::from([(start.clone(), 0)]);
    let mut frontier = vec![start];
    for step in 1..=depth {
        let mut next = Vec::new();
        for id in &frontier {
            for n in neighbours.get(id.as_str()).into_iter().flatten() {
                if !distance.contains_key(*n) {
                    distance.insert(n.to_string(), step);
                    next.push(n.to_string());
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    let walked = |from: &str, to: &str| match (distance.get(from), distance.get(to)) {
        (Some(a), Some(b)) => (*a).min(*b) < depth,
        _ => false,
    };

    let Output {
        schema_version,
        name,
        mut graph,
        report,
    } = output;
    graph.nodes.retain(|n| distance.contains_key(n.id()));
    graph.edges.retain(|e| walked(&e.from, &e.to));
    Ok(Output {
        schema_version,
        name,
        graph,
        report,
    })
}
