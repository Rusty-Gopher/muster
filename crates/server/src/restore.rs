//! Saved trees use pane indices, never process or runtime pane IDs.
use crate::config::{TabSpec, quote, tab_specs};
use crate::layout::Node;
use crate::state::{Launch, MAX_PANES, PaneRt, Spawn, State, Tab};
use toml::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Saved {
    pub panes: Vec<TabSpec>,
    tree: Node,
    focus: usize,
}

fn encode(node: &Node, t: &Tab, out: &mut String) -> Option<()> {
    match node {
        Node::Leaf(id) => out.push_str(&format!("{} ", t.panes.iter().position(|p| p.id == *id)?)),
        Node::Split {
            side_by_side,
            ratio,
            a,
            b,
        } => {
            out.push_str(&format!(
                "{}{ratio} ",
                if *side_by_side { 'v' } else { 'h' }
            ));
            encode(a, t, out)?;
            encode(b, t, out)?;
        }
    }
    Some(())
}

pub fn write_tab(t: &Tab, out: &mut String) -> Option<()> {
    let mut tree = String::new();
    encode(&t.tree, t, &mut tree)?;
    let focus = t.panes.iter().position(|p| p.id == t.focus)?;
    out.push_str(&format!("tree = {}\nfocus = {focus}\n", quote(tree.trim())));
    for p in &t.panes {
        out.push_str("[[workspace.tab.pane]]\n");
        // It comes back as a plain shell, so it must not claim to be a report.
        if let Some(name) = p.name.as_ref().filter(|_| !p.snapshot) {
            out.push_str(&format!("name = {}\n", quote(name)));
        }
        if let Some(h) = &p.host {
            out.push_str(&format!("host = {}\n", quote(h)));
        } else if let Some(path) = p.dir.as_ref().and_then(|d| d.to_str()) {
            out.push_str(&format!("dir = {}\n", quote(path)));
        }
    }
    Some(())
}

fn decode(
    tokens: &mut std::str::SplitWhitespace<'_>,
    seen: &mut [bool],
    depth: usize,
) -> Option<Node> {
    if depth >= seen.len() {
        return None;
    }
    let token = tokens.next()?;
    if let Some(rest) = token.strip_prefix(['v', 'h']) {
        let ratio = rest.parse().ok()?;
        if !(100..=900).contains(&ratio) {
            return None;
        }
        Some(Node::Split {
            side_by_side: token.starts_with('v'),
            ratio,
            a: Box::new(decode(tokens, seen, depth + 1)?),
            b: Box::new(decode(tokens, seen, depth + 1)?),
        })
    } else {
        let i: usize = token.parse().ok()?;
        if std::mem::replace(seen.get_mut(i)?, true) {
            return None;
        }
        Some(Node::Leaf(i as u64))
    }
}

pub fn parse(item: &Value) -> Result<TabSpec, String> {
    let mut tab = item.clone();
    let t = tab.as_table_mut().ok_or("invalid tab")?;
    let saved = if let Some(items) = t.remove("pane") {
        if items
            .as_array()
            .is_none_or(|a| a.is_empty() || a.len() > MAX_PANES)
            || t.contains_key("host")
            || t.contains_key("dir")
        {
            return Err("invalid pane list".into());
        }
        let panes = tab_specs(Some(&items))?;
        let focus = t
            .remove("focus")
            .and_then(|v| v.as_integer())
            .and_then(|i| usize::try_from(i).ok())
            .filter(|i| *i < panes.len())
            .ok_or("invalid focus")?;
        let tree = t.remove("tree").ok_or("missing tree")?;
        let mut tokens = tree.as_str().ok_or("invalid tree")?.split_whitespace();
        let mut seen = vec![false; panes.len()];
        let tree = decode(&mut tokens, &mut seen, 0)
            .filter(|_| tokens.next().is_none() && seen.iter().all(|v| *v))
            .ok_or("invalid split tree")?;
        Some(Saved { panes, tree, focus })
    } else {
        None
    };
    let mut spec = tab_specs(Some(&Value::Array(vec![tab])))?.remove(0);
    spec.saved = saved;
    Ok(spec)
}

fn remap(tree: &mut Node, panes: &[PaneRt]) {
    match tree {
        Node::Leaf(i) => *i = panes[*i as usize].id,
        Node::Split { a, b, .. } => {
            remap(a, panes);
            remap(b, panes);
        }
    }
}

pub fn spawn_tab(st: &State, spec: &TabSpec, dormant: bool, spawn: Spawn) -> std::io::Result<Tab> {
    let specs = spec
        .saved
        .as_ref()
        .map_or(std::slice::from_ref(spec), |s| s.panes.as_slice());
    let mut panes = Vec::new();
    for p in specs {
        let launch = Launch {
            cwd: p.dir.clone(),
            host: p.host.clone(),
            dormant: dormant && p.host.is_some(),
            program: p.read.as_ref().map(|r| r.program()),
            ..Launch::default()
        };
        match spawn(st, launch) {
            Ok(mut pane) => {
                if spec.saved.is_some() {
                    pane.name = p.name.clone();
                }
                pane.snapshot = p.read.is_some();
                panes.push(pane);
            }
            Err(e) => {
                panes.iter().for_each(PaneRt::hang_up);
                return Err(e);
            }
        }
    }
    let (mut tree, focus) = spec
        .saved
        .as_ref()
        .map_or((Node::Leaf(0), 0), |s| (s.tree.clone(), s.focus));
    remap(&mut tree, &panes);
    Ok(Tab {
        name: spec.name.clone(),
        tree,
        focus: panes[focus].id,
        panes,
        zoom: false,
        floating: false,
    })
}

#[test]
fn fr_03_rejects_malformed_trees() {
    for tree in [
        "v500 0 0",
        "h999 0 1",
        "0",
        "0 1",
        "v500 0 2",
        "v500 v500 0 1 1",
        "v500 0",
    ] {
        let text = format!(
            "[[workspace]]\n[[workspace.tab]]\ntree = '{tree}'\nfocus = 0\npane = [{{}},{{}}]\n"
        );
        assert!(crate::config::parse_layout(&text).is_err(), "{tree}");
    }
}

pub(crate) fn split_hosts(panes: Vec<TabSpec>, layout: &str) -> TabSpec {
    fn tree(first: usize, n: usize, side: bool, grid: bool) -> Node {
        if n == 1 {
            return Node::Leaf(first as u64);
        }
        let half = n.div_ceil(2);
        Node::Split {
            side_by_side: side,
            ratio: (half * 1000 / n) as u16,
            a: Box::new(tree(first, half, side ^ grid, grid)),
            b: Box::new(tree(first + half, n - half, side ^ grid, grid)),
        }
    }
    let tree = tree(0, panes.len(), layout != "horizontal", layout == "grid");
    TabSpec {
        saved: Some(Saved {
            panes,
            tree,
            focus: 0,
        }),
        ..Default::default()
    }
}
