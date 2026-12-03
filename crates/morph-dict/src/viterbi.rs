//! Viterbi: the minimum-cost path through a lattice.
//!
//! A path's cost is the sum of its nodes' word costs and the connection costs between adjacent
//! nodes. The forward pass keeps, per node, the cheapest way to reach it (the first of equals);
//! the backward pass walks those choices back from EOS.

use crate::dict::Dictionary;
use crate::error::Error;
use crate::lattice::{self, Feature, Lattice, Node};
use alloc::string::String;
use alloc::vec::Vec;

/// The capacities [`Buffers::trim`] keeps, as for the lattice's nodes.
const RETAINED_NODES: usize = 1 << 16;

/// The cheapest way found to reach one node.
#[derive(Clone, Copy, Debug)]
struct Reached {
    cost: i64,
    /// The predecessor's index; `None` for BOS.
    prev: Option<u32>,
}

/// A reached node ending where the next nodes start.
#[derive(Clone, Copy, Debug)]
struct Predecessor {
    right_id: u16,
    cost: i64,
    index: u32,
}

/// The storage of the passes, kept between lines and calls.
#[derive(Debug, Default)]
pub(crate) struct Buffers {
    /// The cheapest way to reach each node, by node index; `None` for a node nothing reaches.
    reached: Vec<Option<Reached>>,
    predecessors: Predecessors,
    path: Vec<u32>,
}

/// The predecessors of the nodes starting at one offset: for each right id among the reached
/// nodes ending there, the one that reaches it cheapest.
///
/// Predecessors with the same right id pay the same connection cost into any node, so only the
/// cheapest of them can win (the first built, among equals): keeping one per right id gives the
/// same path with fewer edges to try (a quarter fewer for mecab-ko-dic, half for Thai).
#[derive(Debug, Default)]
struct Predecessors {
    list: Vec<Predecessor>,
    /// For each right id, its entry's position in `list`; stale unless that entry holds the
    /// right id, so the table is never cleared, only grown.
    slot_of_right: Vec<u32>,
}

impl Predecessors {
    /// Gathers the reached nodes ending at `end`.
    fn gather(&mut self, lattice: &Lattice<'_, '_>, reached: &[Option<Reached>], end: usize) {
        self.list.clear();
        // The list runs from the last built node back: a later visit is an earlier node, which
        // wins a tie.
        for (index, node) in lattice.ending_at(end) {
            let Some(cost) = reached_at(reached, index).map(|r| r.cost) else {
                continue;
            };
            self.offer(Predecessor {
                right_id: node.right_id(),
                cost,
                index,
            });
        }
    }

    /// Keeps `candidate` unless an entry for its right id is cheaper; it wins a tie.
    fn offer(&mut self, candidate: Predecessor) {
        let right = usize::from(candidate.right_id);
        if right >= self.slot_of_right.len() {
            self.slot_of_right.resize(right.saturating_add(1), u32::MAX);
        }
        let Some(slot) = self.slot_of_right.get_mut(right) else {
            return;
        };
        let held = usize::try_from(*slot)
            .ok()
            .and_then(|at| self.list.get_mut(at))
            .filter(|held| held.right_id == candidate.right_id);
        if let Some(held) = held {
            if candidate.cost <= held.cost {
                *held = candidate;
            }
        } else if let Ok(at) = u32::try_from(self.list.len()) {
            *slot = at;
            self.list.push(candidate);
        }
    }

    /// The cheapest way to reach `node` from the gathered predecessors.
    ///
    /// The winner is the cheapest, the first built among equals (the smallest index). The word cost
    /// is the same for every predecessor, so it is added once, to the winner. Costs are i16 sums
    /// over a line of at most [`crate::DictionaryProfile::max_line_bytes`] bytes, far from
    /// saturating, so the order of the additions does not change the result.
    fn cheapest(&self, node: &Node, dict: &Dictionary) -> Option<Reached> {
        let row = dict.connection_row(node.left_id());
        let (first, rest) = self.list.split_first()?;
        let mut best_cost = first
            .cost
            .saturating_add(i64::from(row.cost(first.right_id)));
        let mut best_index = first.index;
        for prev in rest {
            let cost = prev.cost.saturating_add(i64::from(row.cost(prev.right_id)));
            if cost < best_cost || (cost == best_cost && prev.index < best_index) {
                best_cost = cost;
                best_index = prev.index;
            }
        }
        Some(Reached {
            cost: best_cost.saturating_add(i64::from(node.wcost())),
            prev: Some(best_index),
        })
    }
}

impl Buffers {
    /// Gives back the memory of a line far longer than usual.
    pub(crate) fn trim(&mut self) {
        lattice::trim(&mut self.reached, RETAINED_NODES);
        lattice::trim(&mut self.path, RETAINED_NODES);
    }
}

/// The minimum-cost path through `lattice`, BOS and EOS excluded, as node indices in text
/// order; `None` when no path reaches EOS.
pub(crate) fn best_path<'b>(
    lattice: &Lattice<'_, '_>,
    dict: &Dictionary,
    buffers: &'b mut Buffers,
) -> Option<&'b [u32]> {
    forward(lattice, dict, buffers);
    backward(lattice, buffers)
}

/// Fills `buffers.reached`.
///
/// Nodes are visited in build order, which is start order, and a predecessor ends at the
/// node's start, so it was built (and reached) before the node. The nodes starting at one
/// offset share their predecessors, which are gathered once per offset into a contiguous
/// buffer: the inner loop, run once per edge, reads that buffer and one matrix row.
fn forward(lattice: &Lattice<'_, '_>, dict: &Dictionary, buffers: &mut Buffers) {
    let Buffers {
        reached,
        predecessors,
        ..
    } = buffers;
    let nodes = lattice.nodes();
    reached.clear();
    reached.resize(nodes.len(), None);
    if let Some(bos) = reached.first_mut() {
        *bos = Some(Reached {
            cost: 0,
            prev: None,
        });
    }
    let mut gathered_at = None;
    for (index, node) in nodes.iter().enumerate().skip(1) {
        if gathered_at != Some(node.start()) {
            predecessors.gather(lattice, reached, node.start());
            gathered_at = Some(node.start());
        }
        let best = predecessors.cheapest(node, dict);
        if let Some(slot) = reached.get_mut(index) {
            *slot = best;
        }
    }
}

fn reached_at(reached: &[Option<Reached>], index: u32) -> Option<Reached> {
    *reached.get(usize::try_from(index).ok()?)?
}

/// Where the path ends: the EOS node itself, or with none reached, the cheapest reached word
/// ending the line (upstream MeCrab took the cheapest entry unconditionally, which dropped the
/// last word of a sentence whenever a word beat EOS). Among equals the first built wins.
fn line_end(lattice: &Lattice<'_, '_>, reached: &[Option<Reached>]) -> Option<Reached> {
    let eos = lattice.nodes().len().checked_sub(1)?;
    if let Some(end) = reached.get(eos).copied().flatten() {
        return Some(end);
    }
    let line_end = lattice.nodes().get(eos)?.start();
    // The nodes come last built first, so a later one wins a tie.
    lattice
        .ending_at(line_end)
        .filter_map(|(index, _)| reached_at(reached, index))
        .reduce(|cheapest, candidate| {
            if candidate.cost <= cheapest.cost {
                candidate
            } else {
                cheapest
            }
        })
}

/// Walks the choices back from EOS into `buffers.path`.
fn backward<'b>(lattice: &Lattice<'_, '_>, buffers: &'b mut Buffers) -> Option<&'b [u32]> {
    let Buffers { reached, path, .. } = buffers;
    let end = line_end(lattice, reached)?;
    path.clear();
    let mut cursor = end.prev;
    while let Some(index) = cursor {
        let Some(current) = reached_at(reached, index) else {
            break;
        };
        // BOS has no predecessor and is not part of the path.
        if current.prev.is_some() {
            path.push(index);
        }
        cursor = current.prev;
    }
    path.reverse();
    Some(path.as_slice())
}

/// A node's feature bytes into `out` (cleared first): read from the dictionary only here, for
/// the chosen path.
///
/// # Errors
///
/// [`Error::OutOfBounds`] when a feature string cannot be read.
pub(crate) fn feature_into(node: &Node, dict: &Dictionary, out: &mut Vec<u8>) -> Result<(), Error> {
    match node.feature() {
        // Only dictionary entries carry `Feature::Dictionary`, so the word id names a token.
        Feature::Dictionary => dict.feature_into(node.word_id(), out),
        Feature::Empty => {
            out.clear();
            Ok(())
        }
        Feature::Fallback(category) => {
            out.clear();
            out.extend_from_slice("未知語,".as_bytes());
            out.extend_from_slice(dict.char_name(category).as_bytes());
            Ok(())
        }
    }
}

/// One morpheme of the chosen path: its surface and its feature string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Morpheme {
    surface: String,
    feature: String,
}

impl Morpheme {
    pub(crate) const fn new(surface: String, feature: String) -> Self {
        Self { surface, feature }
    }

    /// The morpheme's text.
    #[must_use]
    pub fn surface(&self) -> &str {
        &self.surface
    }

    /// Its comma-separated feature string; empty for unknown words.
    #[must_use]
    pub fn feature(&self) -> &str {
        &self.feature
    }
}
