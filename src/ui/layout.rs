//! The split tree of panes, each holding tabs. Pure data and operations — no
//! drawing — so it can be tested without a window.
//!
//! Tab *content* (a terminal and its SSH session, a file pane) lives outside this
//! tree, keyed by tab id, so splitting a pane, closing one or dragging a tab
//! elsewhere rebuilds the tree without ever dropping a session.

pub type Id = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabKind {
    Terminal,
    Sftp,
    Local,
}

impl TabKind {
    pub fn label(self) -> &'static str {
        match self {
            TabKind::Terminal => "SSH",
            TabKind::Sftp => "SFTP",
            TabKind::Local => "Local",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub id: Id,
    pub kind: TabKind,
    /// Empty on a local tab — that pane belongs to this machine, not a server.
    pub server_id: String,
    /// Where a local tab starts.
    pub local_path: Option<String>,
}

/// What to open, before it has an id.
#[derive(Clone, Debug)]
pub enum TabSpec {
    Terminal(String),
    Sftp(String),
    Local(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
    pub id: Id,
    pub tabs: Vec<Tab>,
    pub active: Option<Id>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    /// Side by side ("split right").
    H,
    /// One above the other ("split down").
    V,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    pub id: Id,
    pub dir: Dir,
    pub ratio: f32,
    pub first: Box<Node>,
    pub second: Box<Node>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Leaf(Leaf),
    Split(Split),
}

impl Node {
    pub fn leaf(&self, id: Id) -> Option<&Leaf> {
        match self {
            Node::Leaf(l) => (l.id == id).then_some(l),
            Node::Split(s) => s.first.leaf(id).or_else(|| s.second.leaf(id)),
        }
    }

    fn leaf_mut(&mut self, id: Id) -> Option<&mut Leaf> {
        match self {
            Node::Leaf(l) => (l.id == id).then_some(l),
            Node::Split(s) => {
                if let Some(l) = s.first.leaf_mut(id) {
                    return Some(l);
                }
                s.second.leaf_mut(id)
            }
        }
    }

    pub fn leaves(&self) -> Vec<&Leaf> {
        match self {
            Node::Leaf(l) => vec![l],
            Node::Split(s) => {
                let mut v = s.first.leaves();
                v.extend(s.second.leaves());
                v
            }
        }
    }

    /// Every tab in the tree, in layout order.
    pub fn tabs(&self) -> Vec<&Tab> {
        self.leaves().into_iter().flat_map(|l| l.tabs.iter()).collect()
    }

    /// Replaces the leaf `id` with whatever `f` makes of it.
    fn replace_leaf(&mut self, id: Id, f: &mut dyn FnMut(Leaf) -> Node) -> bool {
        match self {
            Node::Leaf(l) if l.id == id => {
                let taken = std::mem::replace(l, Leaf { id: 0, tabs: vec![], active: None });
                *self = f(taken);
                true
            }
            Node::Leaf(_) => false,
            Node::Split(s) => s.first.replace_leaf(id, f) || s.second.replace_leaf(id, f),
        }
    }

    fn set_ratio(&mut self, split_id: Id, ratio: f32) {
        if let Node::Split(s) = self {
            if s.id == split_id {
                s.ratio = ratio.clamp(0.1, 0.9);
            }
            s.first.set_ratio(split_id, ratio);
            s.second.set_ratio(split_id, ratio);
        }
    }

    /// Removes the leaf; its sibling takes the parent's place.
    fn remove_leaf(self, id: Id) -> Option<Node> {
        match self {
            Node::Leaf(l) => (l.id != id).then_some(Node::Leaf(l)),
            Node::Split(s) => {
                let first = s.first.remove_leaf(id);
                let second = s.second.remove_leaf(id);
                match (first, second) {
                    (None, second) => second,
                    (first, None) => first,
                    (Some(first), Some(second)) => Some(Node::Split(Split {
                        first: Box::new(first),
                        second: Box::new(second),
                        ..s
                    })),
                }
            }
        }
    }
}

/// Ids are unique across every layout in the process — each window has its own,
/// and tabs move between them keeping their id, which is what their content is
/// keyed by.
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub struct Layout {
    pub root: Node,
    pub active_pane: Id,
}

impl Default for Layout {
    fn default() -> Self {
        Self::new()
    }
}

impl Layout {
    pub fn new() -> Layout {
        let mut layout = Layout { root: Node::Leaf(Leaf { id: 0, tabs: vec![], active: None }), active_pane: 0 };
        let leaf = layout.new_leaf();
        layout.active_pane = leaf.id;
        layout.root = Node::Leaf(leaf);
        layout
    }

    /// A layout of one pane holding `tab` — a tab dragged out into a window of its own.
    pub fn with_tab(tab: Tab) -> Layout {
        let mut layout = Layout::new();
        let pane = layout.active_pane;
        layout.insert_tab(pane, tab, None);
        layout
    }

    fn uid(&mut self) -> Id {
        NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    /// The pane holding the tab.
    pub fn pane_of(&self, tab: Id) -> Option<Id> {
        self.root.leaves().into_iter().find(|l| l.tabs.iter().any(|t| t.id == tab)).map(|l| l.id)
    }

    pub fn is_empty(&self) -> bool {
        self.root.leaves().iter().all(|l| l.tabs.is_empty())
    }

    /// Takes a tab out, to go to another layout. Its pane stays, even if empty.
    pub fn take_tab(&mut self, tab: Id) -> Option<Tab> {
        let pane = self.pane_of(tab)?;
        let leaf = self.root.leaf_mut(pane)?;
        let idx = leaf.tabs.iter().position(|t| t.id == tab)?;
        let taken = leaf.tabs.remove(idx);
        if leaf.active == Some(tab) {
            leaf.active = leaf.tabs.get(idx).or_else(|| idx.checked_sub(1).and_then(|i| leaf.tabs.get(i))).map(|t| t.id);
        }
        Some(taken)
    }

    /// Puts a tab from another layout into a pane, at `index` or at the end, and
    /// shows it.
    pub fn insert_tab(&mut self, pane: Id, tab: Tab, index: Option<usize>) {
        let Some(leaf) = self.root.leaf_mut(pane) else { return };
        let id = tab.id;
        let at = index.unwrap_or(leaf.tabs.len()).min(leaf.tabs.len());
        leaf.tabs.insert(at, tab);
        leaf.active = Some(id);
        self.active_pane = pane;
    }

    fn new_leaf(&mut self) -> Leaf {
        Leaf { id: self.uid(), tabs: vec![], active: None }
    }

    fn make_tab(&mut self, spec: TabSpec) -> Tab {
        let id = self.uid();
        match spec {
            TabSpec::Terminal(server_id) => Tab { id, kind: TabKind::Terminal, server_id, local_path: None },
            TabSpec::Sftp(server_id) => Tab { id, kind: TabKind::Sftp, server_id, local_path: None },
            TabSpec::Local(path) => Tab { id, kind: TabKind::Local, server_id: String::new(), local_path: path },
        }
    }

    /// The server of the tab in front in the active pane, if it has one.
    pub fn active_server(&self) -> Option<String> {
        self.active_tab().map(|t| t.server_id.clone()).filter(|id| !id.is_empty())
    }

    pub fn leaf(&self, id: Id) -> Option<&Leaf> {
        self.root.leaf(id)
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        let leaf = self.leaf(self.active_pane)?;
        leaf.tabs.iter().find(|t| Some(t.id) == leaf.active)
    }

    pub fn split_pane(&mut self, pane: Id, dir: Dir) {
        let new_leaf = self.new_leaf();
        let new_id = new_leaf.id;
        let split_id = self.uid();
        let mut new_leaf = Some(new_leaf);
        self.root.replace_leaf(pane, &mut |old| {
            Node::Split(Split {
                id: split_id,
                dir,
                ratio: 0.5,
                first: Box::new(Node::Leaf(old)),
                second: Box::new(Node::Leaf(new_leaf.take().expect("replaced once"))),
            })
        });
        self.active_pane = new_id;
    }

    /// Split and immediately open a tab in the new pane (atomic — no flash).
    /// Returns the new tab's id.
    pub fn split_and_open(&mut self, pane: Id, dir: Dir, spec: TabSpec) -> Id {
        let tab = self.make_tab(spec);
        let tab_id = tab.id;
        let new_leaf = Leaf { id: self.uid(), tabs: vec![tab], active: Some(tab_id) };
        let new_id = new_leaf.id;
        let split_id = self.uid();
        let mut new_leaf = Some(new_leaf);
        self.root.replace_leaf(pane, &mut |old| {
            Node::Split(Split {
                id: split_id,
                dir,
                ratio: 0.5,
                first: Box::new(Node::Leaf(old)),
                second: Box::new(Node::Leaf(new_leaf.take().expect("replaced once"))),
            })
        });
        self.active_pane = new_id;
        tab_id
    }

    pub fn close_pane(&mut self, pane: Id) {
        let root = std::mem::replace(&mut self.root, Node::Leaf(Leaf { id: 0, tabs: vec![], active: None }));
        self.root = match root.remove_leaf(pane) {
            Some(n) => n,
            None => Node::Leaf(self.new_leaf()),
        };
        if self.root.leaf(self.active_pane).is_none() {
            self.active_pane = self.root.leaves()[0].id;
        }
    }

    pub fn set_ratio(&mut self, split_id: Id, ratio: f32) {
        self.root.set_ratio(split_id, ratio);
    }

    pub fn open_tab(&mut self, pane: Id, spec: TabSpec) -> Id {
        let tab = self.make_tab(spec);
        let id = tab.id;
        if let Some(leaf) = self.root.leaf_mut(pane) {
            leaf.tabs.push(tab);
            leaf.active = Some(id);
            self.active_pane = pane;
        }
        id
    }

    pub fn close_tab(&mut self, pane: Id, tab: Id) {
        let Some(leaf) = self.root.leaf_mut(pane) else { return };
        let Some(idx) = leaf.tabs.iter().position(|t| t.id == tab) else { return };
        leaf.tabs.remove(idx);
        if leaf.active == Some(tab) {
            leaf.active = leaf.tabs.get(idx).or_else(|| idx.checked_sub(1).and_then(|i| leaf.tabs.get(i))).map(|t| t.id);
        }
    }

    /// Closes every tab in the pane except `keep`, which becomes the active one.
    pub fn close_other_tabs(&mut self, pane: Id, keep: Id) {
        let Some(leaf) = self.root.leaf_mut(pane) else { return };
        if !leaf.tabs.iter().any(|t| t.id == keep) {
            return;
        }
        leaf.tabs.retain(|t| t.id == keep);
        leaf.active = Some(keep);
        self.active_pane = pane;
    }

    pub fn set_active_tab(&mut self, pane: Id, tab: Id) {
        if let Some(leaf) = self.root.leaf_mut(pane) {
            leaf.active = Some(tab);
            self.active_pane = pane;
        }
    }

    /// Moves a tab to `to_index` in the target pane, or to its end. The index is
    /// counted in the target's list as it stands during the drag — with the tab
    /// still in its old place — because that is the list the pointer was over.
    /// The same pane on both ends is a reorder.
    pub fn move_tab(&mut self, tab_id: Id, from: Id, to: Id, to_index: Option<usize>) {
        let Some(from_leaf) = self.root.leaf(from) else { return };
        let Some(from_idx) = from_leaf.tabs.iter().position(|t| t.id == tab_id) else { return };
        let tab = from_leaf.tabs[from_idx].clone();

        if from == to {
            let mut at = to_index.unwrap_or(from_leaf.tabs.len());
            // Taking the tab out shifts everything after it one to the left
            if from_idx < at {
                at -= 1;
            }
            if at == from_idx {
                return;
            }
            let leaf = self.root.leaf_mut(from).unwrap();
            leaf.tabs.remove(from_idx);
            leaf.tabs.insert(at.min(leaf.tabs.len()), tab);
            leaf.active = Some(tab_id);
            self.active_pane = from;
            return;
        }

        if self.root.leaf(to).is_none() {
            return;
        }
        let source = self.root.leaf_mut(from).unwrap();
        source.tabs.remove(from_idx);
        if source.active == Some(tab_id) {
            source.active = source
                .tabs
                .get(from_idx)
                .or_else(|| from_idx.checked_sub(1).and_then(|i| source.tabs.get(i)))
                .map(|t| t.id);
        }
        let target = self.root.leaf_mut(to).unwrap();
        let at = to_index.unwrap_or(target.tabs.len()).min(target.tabs.len());
        target.tabs.insert(at, tab);
        target.active = Some(tab_id);
        self.active_pane = to;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(layout: &Layout, pane: Id) -> Vec<String> {
        layout.leaf(pane).unwrap().tabs.iter().map(|t| t.server_id.clone()).collect()
    }

    fn open(layout: &mut Layout, pane: Id, name: &str) -> Id {
        layout.open_tab(pane, TabSpec::Terminal(name.into()))
    }

    #[test]
    fn splitting_keeps_every_tab() {
        let mut l = Layout::new();
        let p1 = l.active_pane;
        let t = open(&mut l, p1, "a");
        l.split_pane(p1, Dir::H);
        let p2 = l.active_pane;
        assert_ne!(p1, p2);
        assert_eq!(l.root.leaves().len(), 2);
        assert_eq!(l.root.tabs().iter().map(|t| t.id).collect::<Vec<_>>(), [t]);
        assert!(matches!(&l.root, Node::Split(s) if s.dir == Dir::H && s.ratio == 0.5));
    }

    #[test]
    fn closing_a_pane_promotes_its_sibling() {
        let mut l = Layout::new();
        let p1 = l.active_pane;
        l.split_pane(p1, Dir::H);
        let p2 = l.active_pane;
        l.split_pane(p2, Dir::V);
        let p3 = l.active_pane;
        l.close_pane(p3);
        assert_eq!(l.root.leaves().len(), 2);
        assert!(l.leaf(l.active_pane).is_some());
        l.close_pane(p2);
        assert!(matches!(l.root, Node::Leaf(_)));
        // The last pane cannot disappear
        l.close_pane(p1);
        assert!(matches!(l.root, Node::Leaf(_)));
        assert!(l.leaf(l.active_pane).is_some());
    }

    #[test]
    fn closing_the_active_tab_activates_a_neighbour() {
        let mut l = Layout::new();
        let p = l.active_pane;
        let a = open(&mut l, p, "a");
        let b = open(&mut l, p, "b");
        let c = open(&mut l, p, "c");
        l.set_active_tab(p, b);
        l.close_tab(p, b);
        assert_eq!(l.leaf(p).unwrap().active, Some(c));
        l.close_tab(p, c);
        assert_eq!(l.leaf(p).unwrap().active, Some(a));
        l.close_tab(p, a);
        assert_eq!(l.leaf(p).unwrap().active, None);
    }

    #[test]
    fn close_other_tabs_keeps_only_the_chosen_one() {
        let mut l = Layout::new();
        let p = l.active_pane;
        open(&mut l, p, "a");
        let b = open(&mut l, p, "b");
        open(&mut l, p, "c");
        l.close_other_tabs(p, b);
        assert_eq!(names(&l, p), ["b"]);
        assert_eq!(l.leaf(p).unwrap().active, Some(b));
        // An unknown tab changes nothing
        l.close_other_tabs(p, 9999);
        assert_eq!(names(&l, p), ["b"]);
    }

    #[test]
    fn reordering_within_a_pane_counts_the_pre_drag_list() {
        let mut l = Layout::new();
        let p = l.active_pane;
        let a = open(&mut l, p, "a");
        open(&mut l, p, "b");
        open(&mut l, p, "c");
        // Drop `a` after `b` (index 2 in the list as it stood with `a` still in place)
        l.move_tab(a, p, p, Some(2));
        assert_eq!(names(&l, p), ["b", "a", "c"]);
        // Dropping where it already is changes nothing
        l.move_tab(a, p, p, Some(1));
        l.move_tab(a, p, p, Some(2));
        assert_eq!(names(&l, p), ["b", "a", "c"]);
        // To the very end
        l.move_tab(a, p, p, None);
        assert_eq!(names(&l, p), ["b", "c", "a"]);
    }

    #[test]
    fn moving_a_tab_to_another_pane() {
        let mut l = Layout::new();
        let p1 = l.active_pane;
        let a = open(&mut l, p1, "a");
        open(&mut l, p1, "b");
        l.split_pane(p1, Dir::H);
        let p2 = l.active_pane;
        let x = open(&mut l, p2, "x");
        l.move_tab(a, p1, p2, Some(0));
        assert_eq!(names(&l, p1), ["b"]);
        assert_eq!(names(&l, p2), ["a", "x"]);
        assert_eq!(l.leaf(p2).unwrap().active, Some(a));
        assert_eq!(l.active_pane, p2);
        let _ = x;
    }

    #[test]
    fn split_and_open_puts_the_tab_in_the_new_pane() {
        let mut l = Layout::new();
        let p1 = l.active_pane;
        open(&mut l, p1, "a");
        let t = l.split_and_open(p1, Dir::H, TabSpec::Sftp("a".into()));
        let tab = l.active_tab().unwrap();
        assert_eq!((tab.id, tab.kind), (t, TabKind::Sftp));
        assert_ne!(l.active_pane, p1);
    }

    #[test]
    fn ratio_is_clamped() {
        let mut l = Layout::new();
        let p = l.active_pane;
        l.split_pane(p, Dir::V);
        let Node::Split(s) = &l.root else { panic!() };
        let id = s.id;
        l.set_ratio(id, 0.99);
        assert!(matches!(&l.root, Node::Split(s) if s.ratio == 0.9));
        l.set_ratio(id, -1.0);
        assert!(matches!(&l.root, Node::Split(s) if s.ratio == 0.1));
    }
}
