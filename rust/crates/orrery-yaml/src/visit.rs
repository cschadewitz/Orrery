//! Walks a tree in document order (`visit.js`).

use crate::nodes::{Node, Pair};

enum Step {
    Node(Node),
    Pair(Pair),
}

/// Calls `f` for each scalar, collection and alias. A collection comes before its items.
pub(crate) fn visit(root: &Node, f: &mut impl FnMut(&Node)) {
    let mut stack = vec![Step::Node(root.clone())];
    while let Some(step) = stack.pop() {
        let node = match step {
            Step::Node(Node::Pair(pair)) => {
                stack.push(Step::Pair(*pair));
                continue;
            }
            Step::Node(node) => node,
            Step::Pair(pair) => {
                stack.push(Step::Node(pair.value));
                stack.push(Step::Node(pair.key));
                continue;
            }
        };
        if !node.is_node() {
            continue;
        }
        f(&node);
        match &node {
            Node::Map(map) => stack.extend(map.borrow().items.iter().rev().cloned().map(Step::Pair)),
            Node::Seq(seq) => stack.extend(seq.borrow().items.iter().rev().cloned().map(Step::Node)),
            _ => {}
        }
    }
}
