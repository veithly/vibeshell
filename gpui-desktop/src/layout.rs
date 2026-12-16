//! Workspace layout state. The renderer never applies a temporary 0/100 split
//! while dragging: a preview is a revision-bound plan, not a mutation.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub type PageId = u64;
pub const MAX_PANES: usize = 9;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Node {
    Pane(PageId),
    Split {
        axis: Axis,
        /// First child's share in hundredths of a percent.
        first_share: u16,
        first: Box<Node>,
        second: Box<Node>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutError {
    SamePage,
    MissingPage,
    DuplicatePage,
    PaneLimit,
    InvalidRatio,
    InvalidPath,
    StalePlan,
    RevisionExhausted,
}

pub struct Layout {
    root: Node,
    revision: u64,
}

#[must_use = "discard the plan to cancel, or pass it to Layout::commit to apply"]
pub struct DropPlan {
    revision: u64,
    before: Node,
    after: Node,
}

impl Layout {
    pub fn new(root: Node) -> Result<Self, LayoutError> {
        let mut pages = BTreeSet::new();
        root.validate(&mut pages)?;
        if pages.len() > MAX_PANES {
            return Err(LayoutError::PaneLimit);
        }
        Ok(Self { root, revision: 0 })
    }

    pub fn root(&self) -> &Node {
        &self.root
    }

    /// Plan a move within the workspace. Callers may discard the plan on
    /// Escape, focus loss, or pointer release outside the workspace.
    pub fn plan_move(
        &self,
        source: PageId,
        target: PageId,
        edge: Edge,
    ) -> Result<DropPlan, LayoutError> {
        if source == target {
            return Err(LayoutError::SamePage);
        }
        if !self.root.contains(source) || !self.root.contains(target) {
            return Err(LayoutError::MissingPage);
        }
        let (next, removed) = self.root.clone().remove(source);
        debug_assert!(removed);
        let Some(next) = next else {
            return Err(LayoutError::MissingPage);
        };
        self.plan(next, source, target, edge)
    }

    /// Plan to add an already-open tab or a page from another window.
    /// Cross-window callers must not remove the original before destination
    /// admission is acknowledged, and must preserve the same session identity.
    pub fn plan_add(
        &self,
        incoming: PageId,
        target: PageId,
        edge: Edge,
    ) -> Result<DropPlan, LayoutError> {
        if self.root.contains(incoming) {
            return Err(LayoutError::DuplicatePage);
        }
        if !self.root.contains(target) {
            return Err(LayoutError::MissingPage);
        }
        self.plan(self.root.clone(), incoming, target, edge)
    }

    fn plan(
        &self,
        mut next: Node,
        incoming: PageId,
        target: PageId,
        edge: Edge,
    ) -> Result<DropPlan, LayoutError> {
        if !next.insert(incoming, target, edge) {
            return Err(LayoutError::MissingPage);
        }
        Self::new(next.clone())?;
        Ok(DropPlan {
            revision: self.revision,
            before: self.root.clone(),
            after: next,
        })
    }

    /// Resize the split at this path without changing page ownership.
    /// A false step selects the first child, true selects the second.
    pub fn resize(&mut self, path: &[bool], first_share: u16) -> Result<(), LayoutError> {
        let mut node = &mut self.root;
        for &second_child in path {
            let Node::Split { first, second, .. } = node else {
                return Err(LayoutError::InvalidPath);
            };
            node = if second_child { second } else { first };
        }
        let Node::Split {
            first_share: share, ..
        } = node
        else {
            return Err(LayoutError::InvalidPath);
        };
        let next = first_share.clamp(1000, 9000);
        if *share != next {
            self.revision = self
                .revision
                .checked_add(1)
                .ok_or(LayoutError::RevisionExhausted)?;
            *share = next;
        }
        Ok(())
    }

    pub fn commit(&mut self, plan: DropPlan) -> Result<(), LayoutError> {
        if self.revision != plan.revision || self.root != plan.before {
            return Err(LayoutError::StalePlan);
        }
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(LayoutError::RevisionExhausted)?;
        self.root = plan.after;
        Ok(())
    }
}

impl Node {
    fn validate(&self, pages: &mut BTreeSet<PageId>) -> Result<(), LayoutError> {
        match self {
            Self::Pane(id) => pages
                .insert(*id)
                .then_some(())
                .ok_or(LayoutError::DuplicatePage),
            Self::Split {
                first_share,
                first,
                second,
                ..
            } => {
                if !(1..=9999).contains(first_share) {
                    return Err(LayoutError::InvalidRatio);
                }
                first.validate(pages)?;
                second.validate(pages)
            }
        }
    }

    pub(crate) fn contains(&self, id: PageId) -> bool {
        match self {
            Self::Pane(this) => *this == id,
            Self::Split { first, second, .. } => first.contains(id) || second.contains(id),
        }
    }

    pub(crate) fn remove(self, id: PageId) -> (Option<Self>, bool) {
        match self {
            Self::Pane(this) if this == id => (None, true),
            Self::Pane(_) => (Some(self), false),
            Self::Split {
                axis,
                first_share,
                first,
                second,
            } => {
                let (first, removed_left) = first.remove(id);
                let (second, removed_right) = second.remove(id);
                let next = match (first, second) {
                    (Some(first), Some(second)) => Some(Self::Split {
                        axis,
                        first_share,
                        first: Box::new(first),
                        second: Box::new(second),
                    }),
                    (one, None) | (None, one) => one,
                };
                (next, removed_left || removed_right)
            }
        }
    }

    fn insert(&mut self, id: PageId, target: PageId, edge: Edge) -> bool {
        match self {
            Self::Pane(this) if *this == target => {
                let axis = match edge {
                    Edge::Left | Edge::Right => Axis::Horizontal,
                    Edge::Top | Edge::Bottom => Axis::Vertical,
                };
                let (first, second) = match edge {
                    Edge::Left | Edge::Top => (id, target),
                    Edge::Right | Edge::Bottom => (target, id),
                };
                *self = Self::Split {
                    axis,
                    first_share: 5000,
                    first: Box::new(Self::Pane(first)),
                    second: Box::new(Self::Pane(second)),
                };
                true
            }
            Self::Split { first, second, .. } => {
                first.insert(id, target, edge) || second.insert(id, target, edge)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(axis: Axis, share: u16, a: Node, b: Node) -> Node {
        Node::Split {
            axis,
            first_share: share,
            first: Box::new(a),
            second: Box::new(b),
        }
    }

    #[test]
    fn canceled_hover_is_nonmutating() {
        let initial = split(Axis::Horizontal, 2900, Node::Pane(1), Node::Pane(2));
        let layout = Layout::new(initial.clone()).unwrap();
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            let _preview = layout.plan_move(1, 2, edge).unwrap();
            assert_eq!(layout.root(), &initial);
        }
        assert_eq!(layout.root(), &initial);
    }

    #[test]
    fn edge_order_and_axis_are_correct() {
        for (edge, axis, a, b) in [
            (Edge::Left, Axis::Horizontal, 3, 1),
            (Edge::Right, Axis::Horizontal, 1, 3),
            (Edge::Top, Axis::Vertical, 3, 1),
            (Edge::Bottom, Axis::Vertical, 1, 3),
        ] {
            let mut layout = Layout::new(Node::Pane(1)).unwrap();
            let p = layout.plan_add(3, 1, edge).unwrap();
            layout.commit(p).unwrap();
            assert_eq!(
                layout.root(),
                &split(axis, 5000, Node::Pane(a), Node::Pane(b))
            );
        }
    }

    #[test]
    fn preserves_unaffected_ratios_and_never_duplicates() {
        let nested = split(Axis::Vertical, 7000, Node::Pane(3), Node::Pane(4));
        let left = split(Axis::Horizontal, 4900, Node::Pane(1), Node::Pane(2));
        let mut l = Layout::new(split(Axis::Horizontal, 3300, left, nested.clone())).unwrap();
        let plan = l.plan_move(2, 1, Edge::Top).unwrap();
        l.commit(plan).unwrap();
        assert_eq!(
            l.root(),
            &split(
                Axis::Horizontal,
                3300,
                split(Axis::Vertical, 5000, Node::Pane(2), Node::Pane(1)),
                nested
            )
        );
        assert!(matches!(
            l.plan_add(2, 1, Edge::Top),
            Err(LayoutError::DuplicatePage)
        ));
        assert!(matches!(
            l.plan_move(1, 1, Edge::Top),
            Err(LayoutError::SamePage)
        ));
        assert!(matches!(
            l.plan_move(1, 9, Edge::Top),
            Err(LayoutError::MissingPage)
        ));
    }

    #[test]
    fn stale_drop_cannot_clobber_another_commit() {
        let mut l = Layout::new(Node::Pane(1)).unwrap();
        let a = l.plan_add(2, 1, Edge::Left).unwrap();
        let b = l.plan_add(3, 1, Edge::Bottom).unwrap();
        l.commit(b).unwrap();
        assert_eq!(l.commit(a), Err(LayoutError::StalePlan));
        assert!(!l.root().contains(2));
        assert!(l.root().contains(3));
    }

    #[test]
    fn limit_and_zero_split_are_enforced() {
        let invalid = split(Axis::Vertical, 0, Node::Pane(1), Node::Pane(2));
        assert!(matches!(
            Layout::new(invalid),
            Err(LayoutError::InvalidRatio)
        ));
        let duplicate = split(Axis::Vertical, 2000, Node::Pane(1), Node::Pane(1));
        assert!(matches!(
            Layout::new(duplicate),
            Err(LayoutError::DuplicatePage)
        ));
        let mut l = Layout::new(Node::Pane(0)).unwrap();
        for id in 1..MAX_PANES as u64 {
            let p = l.plan_add(id, 0, Edge::Bottom).unwrap();
            l.commit(p).unwrap();
        }
        assert!(matches!(
            l.plan_add(9, 0, Edge::Bottom),
            Err(LayoutError::PaneLimit)
        ));
        let p = l.plan_move(8, 0, Edge::Top).unwrap();
        l.commit(p).unwrap();
    }
    #[test]
    fn resize_clamps_preserves_children_and_invalidates_drop() {
        let original = split(Axis::Vertical, 6500, Node::Pane(1), Node::Pane(2));
        let mut l = Layout::new(original).unwrap();
        let plan = l.plan_move(1, 2, Edge::Left).unwrap();
        assert_eq!(l.resize(&[true], 5000), Err(LayoutError::InvalidPath));
        l.resize(&[], 0).unwrap();
        assert_eq!(
            l.root(),
            &split(Axis::Vertical, 1000, Node::Pane(1), Node::Pane(2))
        );
        assert_eq!(l.commit(plan), Err(LayoutError::StalePlan));
        l.resize(&[], 10000).unwrap();
        let encoded = serde_json::to_string(l.root()).unwrap();
        let restored = Layout::new(serde_json::from_str(&encoded).unwrap()).unwrap();
        assert_eq!(
            restored.root(),
            &split(Axis::Vertical, 9000, Node::Pane(1), Node::Pane(2))
        );
    }
}
