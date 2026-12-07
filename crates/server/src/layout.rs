//! Split-pane layout for one tab (FR-5).

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x as i32
            && x < (self.x + self.w) as i32
            && y >= self.y as i32
            && y < (self.y + self.h) as i32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Border {
    pub x: u16,
    pub y: u16,
    pub len: u16,
    pub upright: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Leaf(u64),
    /// `ratio` is the first child's share in thousandths.
    Split {
        side_by_side: bool,
        ratio: u16,
        a: Box<Node>,
        b: Box<Node>,
    },
}

const MIN_RATIO: u16 = 100;
const MAX_RATIO: u16 = 900;
pub const MIN_W: u16 = 5;
pub const MIN_H: u16 = 3;

/// Splits `total` cells into two parts with one border cell between them.
fn halves(total: u16, ratio: u16) -> (u16, u16) {
    if total < 3 {
        return (total.max(1), 1);
    }
    let a = ((total as u32 - 1) * ratio as u32 / 1000).clamp(1, total as u32 - 2) as u16;
    (a, total - 1 - a)
}

/// The two halves of a split and the border between them.
fn parts(r: Rect, side_by_side: bool, ratio: u16) -> (Rect, Rect, Border) {
    if side_by_side {
        let (wa, wb) = halves(r.w, ratio);
        let bx = (r.x + wa + 1).min(r.x + r.w.saturating_sub(1));
        (
            Rect { w: wa, ..r },
            Rect { x: bx, w: wb, ..r },
            Border {
                x: r.x + wa.min(r.w.saturating_sub(1)),
                y: r.y,
                len: r.h,
                upright: true,
            },
        )
    } else {
        let (ha, hb) = halves(r.h, ratio);
        let by = (r.y + ha + 1).min(r.y + r.h.saturating_sub(1));
        (
            Rect { h: ha, ..r },
            Rect { y: by, h: hb, ..r },
            Border {
                x: r.x,
                y: r.y + ha.min(r.h.saturating_sub(1)),
                len: r.w,
                upright: false,
            },
        )
    }
}

impl Node {
    pub fn contains(&self, id: u64) -> bool {
        match self {
            Node::Leaf(l) => *l == id,
            Node::Split { a, b, .. } => a.contains(id) || b.contains(id),
        }
    }

    pub fn place(&self, r: Rect, panes: &mut Vec<(u64, Rect)>, borders: &mut Vec<Border>) {
        match self {
            Node::Leaf(id) => panes.push((*id, r)),
            Node::Split {
                side_by_side,
                ratio,
                a,
                b,
            } => {
                let (ra, rb, border) = parts(r, *side_by_side, *ratio);
                a.place(ra, panes, borders);
                borders.push(border);
                b.place(rb, panes, borders);
            }
        }
    }

    /// Finds the split whose border is at a cell; `path` then leads to it from the root.
    pub fn find_border(&self, r: Rect, x: u16, y: u16, path: &mut Vec<bool>) -> bool {
        let Node::Split {
            side_by_side,
            ratio,
            a,
            b,
        } = self
        else {
            return false;
        };
        let (ra, rb, border) = parts(r, *side_by_side, *ratio);
        let on = if border.upright {
            x == border.x && y >= border.y && y < border.y + border.len
        } else {
            y == border.y && x >= border.x && x < border.x + border.len
        };
        if on {
            return true;
        }
        for (side, child, rect) in [(false, a, ra), (true, b, rb)] {
            path.push(side);
            if child.find_border(rect, x, y, path) {
                return true;
            }
            path.pop();
        }
        false
    }

    /// Moves the border of the split at `path` to follow the pointer.
    pub fn set_border(&mut self, r: Rect, path: &[bool], x: u16, y: u16) {
        let Node::Split {
            side_by_side,
            ratio,
            a,
            b,
        } = self
        else {
            return;
        };
        match path.split_first() {
            None => {
                let (total, at) = if *side_by_side {
                    (r.w, x.saturating_sub(r.x))
                } else {
                    (r.h, y.saturating_sub(r.y))
                };
                if total >= 3 {
                    let span = total as u32 - 1;
                    *ratio = ((at as u32 * 1000).div_ceil(span) as u16).clamp(MIN_RATIO, MAX_RATIO);
                }
            }
            Some((side, rest)) => {
                let (ra, rb, _) = parts(r, *side_by_side, *ratio);
                if *side {
                    b.set_border(rb, rest, x, y)
                } else {
                    a.set_border(ra, rest, x, y)
                }
            }
        }
    }

    /// Exchanges the places of two panes.
    pub fn swap(&mut self, a: u64, b: u64) {
        self.replace(a, u64::MAX);
        self.replace(b, a);
        self.replace(u64::MAX, b);
    }

    /// Renames a leaf; used when a pane is restarted in place.
    pub fn replace(&mut self, old: u64, new: u64) {
        match self {
            Node::Leaf(id) if *id == old => *id = new,
            Node::Leaf(_) => {}
            Node::Split { a, b, .. } => {
                a.replace(old, new);
                b.replace(old, new);
            }
        }
    }

    /// Puts `new` beside or below the leaf `target`.
    pub fn split(&mut self, target: u64, side_by_side: bool, new: u64) -> bool {
        match self {
            Node::Leaf(id) if *id == target => {
                *self = Node::Split {
                    side_by_side,
                    ratio: 500,
                    a: Box::new(Node::Leaf(target)),
                    b: Box::new(Node::Leaf(new)),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { a, b, .. } => {
                a.split(target, side_by_side, new) || b.split(target, side_by_side, new)
            }
        }
    }

    /// Removes a leaf; its sibling takes the space. `None` when it was the only leaf.
    pub fn remove(self, id: u64) -> Option<Node> {
        match self {
            Node::Leaf(l) if l == id => None,
            leaf @ Node::Leaf(_) => Some(leaf),
            Node::Split {
                side_by_side,
                ratio,
                a,
                b,
            } => match (a.remove(id), b.remove(id)) {
                (Some(a), Some(b)) => Some(Node::Split {
                    side_by_side,
                    ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (Some(n), None) | (None, Some(n)) => Some(n),
                (None, None) => None,
            },
        }
    }

    /// Moves the nearest border around `focus` that runs across `dir`. True when one moved.
    pub fn resize(&mut self, focus: u64, dir: Dir, step: u16) -> bool {
        let Node::Split {
            side_by_side,
            ratio,
            a,
            b,
        } = self
        else {
            return false;
        };
        if !a.contains(focus) && !b.contains(focus) {
            return false;
        }
        if a.resize(focus, dir, step) || b.resize(focus, dir, step) {
            return true;
        }
        let grow = match (dir, *side_by_side) {
            (Dir::Right, true) | (Dir::Down, false) => true,
            (Dir::Left, true) | (Dir::Up, false) => false,
            _ => return false,
        };
        let next = if grow {
            ratio.saturating_add(step)
        } else {
            ratio.saturating_sub(step)
        }
        .clamp(MIN_RATIO, MAX_RATIO);
        let moved = next != *ratio;
        *ratio = next;
        moved
    }
}

/// The pane across the border from `focus` in a direction: the one sharing most of that edge.
pub fn neighbor(panes: &[(u64, Rect)], focus: u64, dir: Dir) -> Option<u64> {
    let f = panes.iter().find(|(id, _)| *id == focus)?.1;
    let shared = |a0: u16, a1: u16, b0: u16, b1: u16| a1.min(b1).saturating_sub(a0.max(b0));
    let score = |r: &Rect| -> u16 {
        let (across_x, across_y) = (
            shared(f.x, f.x + f.w, r.x, r.x + r.w),
            shared(f.y, f.y + f.h, r.y, r.y + r.h),
        );
        match dir {
            Dir::Left if r.x + r.w + 1 == f.x => across_y,
            Dir::Right if f.x + f.w + 1 == r.x => across_y,
            Dir::Up if r.y + r.h + 1 == f.y => across_x,
            Dir::Down if f.y + f.h + 1 == r.y => across_x,
            _ => 0,
        }
    };
    let best = panes
        .iter()
        .filter(|(id, _)| *id != focus)
        .map(|(id, r)| (score(r), *id))
        .filter(|(s, _)| *s > 0)
        .fold(None, |best: Option<(u16, u64)>, c| {
            if best.is_some_and(|b| b.0 >= c.0) {
                best
            } else {
                Some(c)
            }
        });
    best.map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(n: &Node, w: u16, h: u16) -> (Vec<(u64, Rect)>, Vec<Border>) {
        let (mut p, mut b) = (Vec::new(), Vec::new());
        n.place(Rect { x: 0, y: 0, w, h }, &mut p, &mut b);
        (p, b)
    }

    fn tree() -> Node {
        let mut n = Node::Leaf(1);
        assert!(n.split(1, true, 2));
        assert!(n.split(2, false, 3));
        n
    }

    #[test]
    fn fr_05_splits_tile_the_area_with_one_cell_borders() {
        let (p, b) = place(&tree(), 81, 25);
        assert_eq!(
            p,
            vec![
                (
                    1,
                    Rect {
                        x: 0,
                        y: 0,
                        w: 40,
                        h: 25
                    }
                ),
                (
                    2,
                    Rect {
                        x: 41,
                        y: 0,
                        w: 40,
                        h: 12
                    }
                ),
                (
                    3,
                    Rect {
                        x: 41,
                        y: 13,
                        w: 40,
                        h: 12
                    }
                )
            ]
        );
        assert_eq!(
            b,
            vec![
                Border {
                    x: 40,
                    y: 0,
                    len: 25,
                    upright: true
                },
                Border {
                    x: 41,
                    y: 12,
                    len: 40,
                    upright: false
                }
            ]
        );
        let cells: u32 = p.iter().map(|(_, r)| r.w as u32 * r.h as u32).sum::<u32>() + 25 + 40;
        assert_eq!(cells, 81 * 25);
    }

    #[test]
    fn fr_05_focus_moves_to_the_pane_in_that_direction() {
        let (p, _) = place(&tree(), 81, 25);
        assert_eq!(neighbor(&p, 1, Dir::Right), Some(2));
        assert_eq!(neighbor(&p, 2, Dir::Down), Some(3));
        assert_eq!(neighbor(&p, 3, Dir::Up), Some(2));
        assert_eq!(neighbor(&p, 3, Dir::Left), Some(1));
        assert_eq!(neighbor(&p, 1, Dir::Left), None);
        assert_eq!(neighbor(&p, 1, Dir::Up), None);
        assert_eq!(neighbor(&p, 9, Dir::Up), None);
    }

    #[test]
    fn fr_05_closing_a_pane_gives_its_space_to_the_sibling() {
        let n = tree().remove(2).unwrap();
        assert_eq!(
            place(&n, 81, 25).0,
            vec![
                (
                    1,
                    Rect {
                        x: 0,
                        y: 0,
                        w: 40,
                        h: 25
                    }
                ),
                (
                    3,
                    Rect {
                        x: 41,
                        y: 0,
                        w: 40,
                        h: 25
                    }
                )
            ]
        );
        let n = n.remove(1).unwrap();
        assert_eq!(n, Node::Leaf(3));
        assert_eq!(n.clone().remove(7), Some(Node::Leaf(3)));
        assert_eq!(n.remove(3), None);
    }

    #[test]
    fn fr_05_resize_moves_the_nearest_matching_border_and_stops_at_the_limit() {
        let mut n = tree();
        assert!(n.resize(3, Dir::Up, 100));
        assert!(n.resize(3, Dir::Left, 100));
        let (p, _) = place(&n, 81, 25);
        assert_eq!(p[0].1.w, 32);
        assert_eq!((p[1].1.h, p[2].1.h), (9, 15));
        assert!(!n.resize(1, Dir::Up, 100));
        assert!(!n.resize(9, Dir::Left, 100));
        for _ in 0..20 {
            n.resize(1, Dir::Left, 100);
        }
        assert!(!n.resize(1, Dir::Left, 100));
        assert!(
            place(&n, 81, 25)
                .0
                .iter()
                .all(|(_, r)| r.w >= 1 && r.h >= 1)
        );
    }

    #[test]
    fn fr_08_a_border_can_be_found_and_dragged() {
        let mut n = tree();
        let area = Rect {
            x: 0,
            y: 0,
            w: 81,
            h: 25,
        };
        let mut path = Vec::new();
        assert!(n.find_border(area, 40, 7, &mut path) && path.is_empty());
        n.set_border(area, &path, 60, 7);
        assert_eq!(place(&n, 81, 25).0[0].1.w, 60);
        let mut path = Vec::new();
        assert!(n.find_border(area, 70, 12, &mut path));
        assert_eq!(path, vec![true]);
        n.set_border(area, &path, 70, 5);
        let (p, _) = place(&n, 81, 25);
        assert_eq!((p[1].1.h, p[2].1.y), (5, 6));
        n.set_border(area, &path, 70, 500);
        assert!(place(&n, 81, 25).0.iter().all(|(_, r)| r.h >= 1));
        for (x, y) in [(10, 10), (61, 3), (80, 24), (200, 200)] {
            assert!(!n.find_border(area, x, y, &mut Vec::new()), "{x},{y}");
        }
    }

    #[test]
    fn fr_29_swap_exchanges_two_panes() {
        let mut n = tree();
        n.swap(1, 3);
        let (p, _) = place(&n, 81, 25);
        assert_eq!(
            p.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        n.swap(2, 2);
        n.swap(2, 9);
        assert!(n.contains(9) && !n.contains(2));
    }

    #[test]
    fn fr_05_tiny_areas_never_give_empty_or_outside_panes() {
        let mut n = tree();
        n.split(3, true, 4);
        n.split(1, false, 5);
        for (w, h) in [(1, 1), (2, 2), (3, 3), (4, 2), (2, 9), (200, 1)] {
            for (_, r) in place(&n, w, h).0 {
                assert!(
                    r.w >= 1 && r.h >= 1 && r.x < w.max(1) && r.y < h.max(1),
                    "{w}x{h}: {r:?}"
                );
            }
        }
    }
}
