//! Where each node of the activity graph goes: a force layout (nodes push each other away, links
//! pull them to their length) bounded to the room. Pure and deterministic for a seed: the same
//! nodes, in the same order, land at the same places.
//!
//! Hubs are pinned: each gets its place once, kept as a share of the room, so they never move
//! between frames, nor between openings of the view, nor when nodes come and go. A new node starts
//! next to the node it hangs on, the others barely move.

use std::collections::BTreeMap;

use egui::{Vec2, vec2};

use super::graph::{NodeKey, SceneLink};

/// Kept between a node and the room's edges.
pub const MARGIN: f32 = 36.0;
/// Hubs keep this far from the room's edges (a share of its width and height).
const HUB_INSET: f32 = 0.14;
/// How hard nodes push each other away, and how far that reaches.
const REPULSION: f32 = 2600.0;
const REACH: f32 = 260.0;
/// How hard a link pulls (per point of stretch).
const SPRING: f32 = 0.09;
/// How hard the room's middle draws what is not a hub (away from the edges).
const CENTER_PULL: f32 = 0.004;
/// Speed kept from one step to the next, and the fastest a node goes (points per step).
const DAMPING: f32 = 0.82;
const MAX_SPEED: f32 = 14.0;
/// Below this speed everywhere, the layout is at rest.
const REST_SPEED: f32 = 0.05;
/// The room a node keeps around it (its radius and its label's start), and how hard it is kept.
fn personal(k: &NodeKey) -> f32 {
    match k {
        NodeKey::Hub(_) => 26.0,
        NodeKey::Agent(_) => 20.0,
        NodeKey::Subagent(..) => 13.0,
        NodeKey::File(..) => 5.0,
    }
}
const COLLISION: f32 = 1.2;
/// Below this speed everywhere, a still view stops laying out: what is left is not seen.
const SETTLED_SPEED: f32 = 0.25;

#[derive(Clone, Debug)]
struct Body {
    /// From the room's top left corner.
    pos: Vec2,
    vel: Vec2,
}

#[derive(Clone, Debug)]
pub struct Layout {
    seed: u64,
    size: Vec2,
    bodies: BTreeMap<NodeKey, Body>,
    /// Each hub's place, as a share of the room: kept even while its project is not shown.
    hubs: BTreeMap<String, Vec2>,
}

impl Default for Layout {
    fn default() -> Self {
        Layout::new(0x7c61_5e2f)
    }
}

/// A number from `key` and `seed`, the same on every run (FNV-1a).
fn hash(key: &NodeKey, seed: u64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ seed;
    let text = format!("{key:?}");
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// An angle from `key`, in radians.
fn angle(key: &NodeKey, seed: u64) -> f32 {
    (hash(key, seed) % 3600) as f32 / 3600.0 * std::f32::consts::TAU
}

fn finite(v: Vec2) -> Vec2 {
    if v.x.is_finite() && v.y.is_finite() { v } else { Vec2::ZERO }
}

impl Layout {
    pub fn new(seed: u64) -> Self {
        Layout { seed, size: Vec2::ZERO, bodies: BTreeMap::new(), hubs: BTreeMap::new() }
    }

    /// Where a node is, from the room's top left corner.
    pub fn pos(&self, key: &NodeKey) -> Option<Vec2> {
        self.bodies.get(key).map(|b| b.pos)
    }

    pub fn len(&self) -> usize {
        self.bodies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty()
    }

    /// Forgets the places of the hubs whose project is gone (`alive`): a new project may take them.
    pub fn forget_hubs(&mut self, alive: impl Fn(&str) -> bool) {
        self.hubs.retain(|p, _| alive(p));
        self.bodies.retain(|k, _| !matches!(k, NodeKey::Hub(p) if !alive(p)));
    }

    /// The share of the room a hub keeps.
    pub fn hub_share(&self, project: &str) -> Option<Vec2> {
        self.hubs.get(project).copied()
    }

    fn bounds(&self) -> (Vec2, Vec2) {
        let margin = vec2(MARGIN.min(self.size.x / 2.0), MARGIN.min(self.size.y / 2.0));
        (margin, (self.size - margin).max(margin))
    }

    fn clamp(&self, p: Vec2) -> Vec2 {
        let (min, max) = self.bounds();
        finite(p).clamp(min, max)
    }

    /// A place for a new hub: the one farthest from the hubs placed, among spots spread over the
    /// room (the middle first).
    fn hub_place(&self) -> Vec2 {
        let aspect = if self.size.y > 0.0 { (self.size.x / self.size.y).clamp(0.5, 3.0) } else { 1.6 };
        let (cols, rows) = (9, 6);
        let mut best = (f32::MIN, vec2(0.5, 0.5));
        for row in 0..rows {
            for col in 0..cols {
                let share = vec2(HUB_INSET + (1.0 - 2.0 * HUB_INSET) * col as f32 / (cols - 1) as f32, HUB_INSET + (1.0 - 2.0 * HUB_INSET) * row as f32 / (rows - 1) as f32);
                // Distances as seen on screen: the room is wider than high.
                let far = self.hubs.values().map(|h| ((share - *h) * vec2(aspect, 1.0)).length()).fold(f32::MAX, f32::min);
                // Without hubs, the middle; ties go to the first spot.
                let score = if far == f32::MAX { -(share - vec2(0.5, 0.5)).length() } else { far };
                if score > best.0 + 1e-4 {
                    best = (score, share);
                }
            }
        }
        best.1
    }

    /// Takes the nodes to show (each with the node it hangs on, `None` for a hub) in a room of
    /// `size`: a new node gets its place, a node gone is forgotten (a hub keeps its share).
    pub fn sync(&mut self, nodes: &[(NodeKey, Option<NodeKey>)], size: Vec2) {
        let size = finite(size).max(Vec2::ZERO);
        // A room of nothing (a minimized window, a panel squeezed to zero) is no room to lay out in:
        // what was there keeps its place until a real room comes back.
        let flat = |s: Vec2| s.x < 1.0 || s.y < 1.0;
        let size = if flat(size) && !flat(self.size) { self.size } else { size };
        if self.size != size && self.size.x > 0.0 && self.size.y > 0.0 {
            // The room changed: everything keeps its share of it.
            let scale = size / self.size;
            for b in self.bodies.values_mut() {
                b.pos = finite(b.pos * scale);
            }
        }
        self.size = size;
        self.bodies.retain(|k, _| nodes.iter().any(|(n, _)| n == k));
        for (key, parent) in nodes {
            if let NodeKey::Hub(project) = key {
                let share = match self.hubs.get(project) {
                    Some(s) => *s,
                    None => {
                        let s = self.hub_place();
                        self.hubs.insert(project.clone(), s);
                        s
                    }
                };
                let pos = self.clamp(share * size);
                self.bodies.insert(key.clone(), Body { pos, vel: Vec2::ZERO });
                continue;
            }
            if self.bodies.contains_key(key) {
                continue;
            }
            let from = parent.as_ref().and_then(|p| self.pos(p)).unwrap_or(size / 2.0);
            let a = angle(key, self.seed);
            let distance = match key {
                NodeKey::Agent(_) => 60.0,
                NodeKey::Subagent(..) => 40.0,
                _ => 30.0,
            };
            let pos = self.clamp(from + vec2(a.cos(), a.sin()) * distance);
            self.bodies.insert(key.clone(), Body { pos, vel: Vec2::ZERO });
        }
    }

    /// One step of the forces; whether anything still moves.
    pub fn step(&mut self, links: &[SceneLink]) -> bool {
        self.step_speed(links) > REST_SPEED
    }

    /// One step of the forces; the fastest a node moved.
    fn step_speed(&mut self, links: &[SceneLink]) -> f32 {
        let keys: Vec<NodeKey> = self.bodies.keys().cloned().collect();
        let pos: Vec<Vec2> = keys.iter().map(|k| self.bodies[k].pos).collect();
        let index: BTreeMap<&NodeKey, usize> = keys.iter().enumerate().map(|(i, k)| (k, i)).collect();
        let mut force = vec![Vec2::ZERO; keys.len()];
        let charge = |k: &NodeKey| match k {
            NodeKey::Hub(_) => 2.0,
            NodeKey::Agent(_) => 1.4,
            NodeKey::Subagent(..) => 0.9,
            NodeKey::File(..) => 0.45,
        };
        for i in 0..keys.len() {
            for j in i + 1..keys.len() {
                let mut d = pos[i] - pos[j];
                let mut dist = d.length();
                if dist > REACH {
                    continue;
                }
                if dist < 0.01 {
                    // On top of each other: apart, the same way on every run.
                    let a = angle(&keys[i], self.seed ^ j as u64);
                    d = vec2(a.cos(), a.sin());
                    dist = 1.0;
                }
                let mut push = REPULSION * charge(&keys[i]) * charge(&keys[j]) / (dist * dist).max(36.0);
                // Closer than their room: pushed apart hard, so that no node lands on another.
                let room = personal(&keys[i]) + personal(&keys[j]);
                if dist < room {
                    push += (room - dist) * COLLISION;
                }
                let f = d / dist * push;
                force[i] += f;
                force[j] -= f;
            }
        }
        for l in links {
            let (Some(&i), Some(&j)) = (index.get(&l.from), index.get(&l.to)) else { continue };
            let d = pos[j] - pos[i];
            let dist = d.length().max(0.01);
            let f = d / dist * (dist - l.rest) * SPRING;
            force[i] += f;
            force[j] -= f;
        }
        let mut fastest: f32 = 0.0;
        for (i, key) in keys.iter().enumerate() {
            if matches!(key, NodeKey::Hub(_)) {
                continue;
            }
            force[i] += (self.size / 2.0 - pos[i]) * CENTER_PULL;
            let body = &self.bodies[key];
            let mut vel = finite((body.vel + force[i] * 0.1) * DAMPING);
            if vel.length() > MAX_SPEED {
                vel = vel.normalized() * MAX_SPEED;
            }
            let next = self.clamp(body.pos + vel);
            fastest = fastest.max(vel.length());
            let body = self.bodies.get_mut(key).expect("a key of the map");
            body.vel = if next == body.pos + vel { vel } else { (next - body.pos) * 0.5 };
            body.pos = next;
        }
        fastest
    }

    /// Steps until nothing moves to the eye, `max` steps at most (a still view lays the graph out
    /// at once).
    pub fn settle(&mut self, links: &[SceneLink], max: usize) {
        for _ in 0..max {
            if self.step_speed(links) < SETTLED_SPEED {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::activity::graph::{AGENT_TO_SUBAGENT, HUB_TO_AGENT, TO_FILE};

    fn hub(p: &str) -> NodeKey {
        NodeKey::Hub(p.into())
    }

    fn agent(c: &str) -> NodeKey {
        NodeKey::Agent(c.into())
    }

    fn file(c: &str, path: &str) -> NodeKey {
        NodeKey::File(c.into(), path.into())
    }

    /// Three projects, four agents, a subagent and a few files each.
    fn graph() -> (Vec<(NodeKey, Option<NodeKey>)>, Vec<SceneLink>) {
        let mut nodes = vec![(hub("api"), None), (hub("web"), None), (hub("notes"), None)];
        let mut links = Vec::new();
        let mut link = |from: NodeKey, to: NodeKey, rest: f32, nodes: &mut Vec<(NodeKey, Option<NodeKey>)>| {
            nodes.push((to.clone(), Some(from.clone())));
            links.push(SceneLink { from, to, rest });
        };
        for (p, c) in [("api", "c1"), ("api", "c2"), ("web", "c3"), ("notes", "c4")] {
            link(hub(p), agent(c), HUB_TO_AGENT, &mut nodes);
            link(agent(c), NodeKey::Subagent(c.into(), "s".into()), AGENT_TO_SUBAGENT, &mut nodes);
            for n in 0..6 {
                link(agent(c), file(c, &format!("f{n}.rs")), TO_FILE, &mut nodes);
            }
        }
        (nodes, links)
    }

    fn positions(l: &Layout) -> Vec<(NodeKey, Vec2)> {
        l.bodies.iter().map(|(k, b)| (k.clone(), b.pos)).collect()
    }

    const ROOM: Vec2 = vec2(900.0, 600.0);

    fn dist(a: Vec2, b: Vec2) -> f32 {
        (a - b).length()
    }

    #[test]
    fn the_same_seed_gives_the_same_layout() {
        let (nodes, links) = graph();
        let run = |seed| {
            let mut l = Layout::new(seed);
            l.sync(&nodes, ROOM);
            l.settle(&links, 300);
            positions(&l)
        };
        assert_eq!(run(7), run(7));
        assert_ne!(run(7), run(8), "another seed, another layout");
    }

    #[test]
    fn every_node_stays_in_the_room() {
        let (nodes, links) = graph();
        for room in [ROOM, vec2(300.0, 200.0), vec2(60.0, 40.0), vec2(1.0, 1.0)] {
            let mut l = Layout::default();
            l.sync(&nodes, room);
            for _ in 0..400 {
                l.step(&links);
                for (k, p) in positions(&l) {
                    assert!(p.x.is_finite() && p.y.is_finite(), "{k:?} at {p:?}");
                    assert!(p.x >= -0.01 && p.y >= -0.01 && p.x <= room.x + 0.01 && p.y <= room.y + 0.01, "{k:?} at {p:?} out of {room:?}");
                }
            }
        }
    }

    #[test]
    fn zero_or_one_node_never_gives_nan() {
        let mut l = Layout::default();
        l.sync(&[], ROOM);
        assert!(!l.step(&[]));
        assert!(l.is_empty());
        l.sync(&[(agent("c1"), None)], ROOM);
        l.settle(&[], 100);
        let p = l.pos(&agent("c1")).unwrap();
        assert!(p.x.is_finite() && p.y.is_finite());
        l.sync(&[(hub("api"), None)], Vec2::ZERO);
        let p = l.pos(&hub("api")).unwrap();
        assert!(p.x.is_finite() && p.y.is_finite(), "an empty room");
        // Two nodes at the very same place.
        l.sync(&[(agent("a"), None), (agent("b"), None)], ROOM);
        l.bodies.get_mut(&agent("b")).unwrap().pos = l.pos(&agent("a")).unwrap();
        l.settle(&[], 50);
        assert_ne!(l.pos(&agent("a")), l.pos(&agent("b")), "pushed apart");
        assert!(l.pos(&agent("a")).unwrap().x.is_finite());
    }

    #[test]
    fn hubs_keep_their_place_whatever_comes_or_goes() {
        let (nodes, links) = graph();
        let mut l = Layout::default();
        l.sync(&nodes, ROOM);
        l.settle(&links, 300);
        let hubs: Vec<_> = ["api", "web", "notes"].map(|p| l.pos(&hub(p)).unwrap()).into();
        // Spread out, not on top of each other.
        assert!(dist(hubs[0], hubs[1]) > 150.0 && dist(hubs[1], hubs[2]) > 150.0 && dist(hubs[0], hubs[2]) > 150.0, "{hubs:?}");
        // Files come and go, an agent leaves.
        let fewer: Vec<_> = nodes.iter().filter(|(k, _)| !matches!(k, NodeKey::File(c, _) if c == "c1") && *k != agent("c4")).cloned().collect();
        l.sync(&fewer, ROOM);
        l.settle(&links, 300);
        assert_eq!(["api", "web", "notes"].map(|p| l.pos(&hub(p)).unwrap()).to_vec(), hubs);
        // The view closes (nothing shown), then opens again.
        l.sync(&[], ROOM);
        l.sync(&nodes, ROOM);
        assert_eq!(["api", "web", "notes"].map(|p| l.pos(&hub(p)).unwrap()).to_vec(), hubs);
        // A larger window: the same share of it.
        let share = l.hub_share("web").unwrap();
        l.sync(&nodes, ROOM * 2.0);
        assert_eq!(l.hub_share("web"), Some(share));
        assert!((l.pos(&hub("web")).unwrap() - share * ROOM * 2.0).length() < 0.01);
    }

    #[test]
    fn a_new_node_barely_moves_the_others() {
        let (nodes, links) = graph();
        let mut l = Layout::default();
        l.sync(&nodes, ROOM);
        l.settle(&links, 2000);
        let before = positions(&l);
        let mut more = nodes.clone();
        more.push((file("c3", "new.rs"), Some(agent("c3"))));
        let mut links = links.clone();
        links.push(SceneLink { from: agent("c3"), to: file("c3", "new.rs"), rest: TO_FILE });
        l.sync(&more, ROOM);
        let new = l.pos(&file("c3", "new.rs")).unwrap();
        assert!(dist(new, l.pos(&agent("c3")).unwrap()) < 40.0, "starts next to its agent");
        l.step(&links);
        for (k, p) in before {
            let moved = dist(p, l.pos(&k).unwrap());
            assert!(moved < 15.0, "{k:?} moved {moved}");
        }
    }

    #[test]
    fn a_hub_hidden_then_shown_again_comes_back_to_its_place() {
        let mut l = Layout::default();
        let both = [(hub("api"), None), (hub("web"), None)];
        l.sync(&both, ROOM);
        let (api, web) = (l.pos(&hub("api")).unwrap(), l.pos(&hub("web")).unwrap());
        // `api` hidden: it takes no room, `web` stays where it is.
        l.sync(&both[1..], ROOM);
        assert_eq!((l.len(), l.pos(&hub("web"))), (1, Some(web)));
        l.sync(&[(hub("new"), None)], ROOM);
        l.sync(&both, ROOM);
        assert_eq!((l.pos(&hub("api")), l.pos(&hub("web"))), (Some(api), Some(web)), "back where they were");
        assert_ne!(l.hub_share("new"), l.hub_share("api"), "a new hub does not take a hidden one's place");
    }

    #[test]
    fn a_removed_projects_place_is_given_to_the_next_one() {
        let mut l = Layout::default();
        l.sync(&[(hub("api"), None)], ROOM);
        let place = l.hub_share("api");
        l.forget_hubs(|p| p != "api");
        assert_eq!((l.hub_share("api"), l.len()), (None, 0));
        l.sync(&[(hub("web"), None)], ROOM);
        assert_eq!(l.hub_share("web"), place, "the first place again");
    }

    #[test]
    fn nodes_never_settle_on_top_of_each_other() {
        let (nodes, links) = graph();
        let mut l = Layout::default();
        l.sync(&nodes, ROOM);
        l.settle(&links, 2000);
        let all = positions(&l);
        for (i, (a, pa)) in all.iter().enumerate() {
            for (b, pb) in &all[i + 1..] {
                if matches!(a, NodeKey::File(..)) || matches!(b, NodeKey::File(..)) {
                    continue;
                }
                assert!(dist(*pa, *pb) > 14.0, "{a:?} on {b:?}: {}", dist(*pa, *pb));
            }
        }
    }

    #[test]
    fn huge_negative_or_broken_rooms_keep_every_node_finite_and_inside() {
        let (nodes, links) = graph();
        let mut l = Layout::default();
        for room in [ROOM, vec2(1e30, 1e30), vec2(-400.0, -300.0), vec2(f32::NAN, 600.0), vec2(f32::INFINITY, f32::INFINITY), vec2(0.0, 600.0), vec2(5000.0, 0.0), ROOM] {
            l.sync(&nodes, room);
            for _ in 0..20 {
                l.step(&links);
            }
            let size = l.size;
            assert!(size.x.is_finite() && size.y.is_finite() && size.x >= 0.0 && size.y >= 0.0, "{room:?} kept as {size:?}");
            for (k, p) in positions(&l) {
                assert!(p.x.is_finite() && p.y.is_finite(), "{room:?}: {k:?} at {p:?}");
                assert!(p.x >= -0.01 && p.y >= -0.01 && p.x <= size.x + 0.01 && p.y <= size.y + 0.01, "{room:?}: {k:?} at {p:?}");
            }
        }
    }

    #[test]
    fn thirty_agents_and_forty_files_settle_within_the_still_view_budget() {
        // Six projects, thirty agents, two subagents each, forty files: what a busy day shows.
        let mut nodes: Vec<(NodeKey, Option<NodeKey>)> = (0..6).map(|p| (hub(&format!("p{p}")), None)).collect();
        let mut links = Vec::new();
        for c in 0..30 {
            let (h, a) = (hub(&format!("p{}", c % 6)), agent(&format!("c{c}")));
            nodes.push((a.clone(), Some(h.clone())));
            links.push(SceneLink { from: h, to: a.clone(), rest: HUB_TO_AGENT });
            for s in 0..2 {
                let k = NodeKey::Subagent(format!("c{c}"), format!("s{s}"));
                nodes.push((k.clone(), Some(a.clone())));
                links.push(SceneLink { from: a.clone(), to: k, rest: AGENT_TO_SUBAGENT });
            }
        }
        for f in 0..40 {
            let (a, k) = (agent(&format!("c{}", f % 30)), file(&format!("c{}", f % 30), &format!("f{f}.rs")));
            nodes.push((k.clone(), Some(a.clone())));
            links.push(SceneLink { from: a, to: k, rest: TO_FILE });
        }
        let mut l = Layout::default();
        l.sync(&nodes, vec2(1100.0, 700.0));
        assert_eq!(l.len(), 6 + 30 + 60 + 40);
        let start = std::time::Instant::now();
        l.settle(&links, 600);
        let took = start.elapsed();
        eprintln!("600 steps of {} nodes: {took:?}", l.len());
        for (k, p) in positions(&l) {
            assert!(p.x.is_finite() && p.y.is_finite() && p.x <= 1100.0 && p.y <= 700.0, "{k:?} at {p:?}");
        }
    }

    #[test]
    fn a_room_that_shrinks_to_nothing_and_comes_back_keeps_the_nodes_where_they_were() {
        let (nodes, links) = graph();
        let mut l = Layout::default();
        l.sync(&nodes, ROOM);
        l.settle(&links, 2000);
        let before = positions(&l);
        l.sync(&nodes, Vec2::ZERO);
        l.sync(&nodes, ROOM);
        for (k, p) in before {
            let moved = dist(p, l.pos(&k).unwrap());
            assert!(moved < 1.0, "{k:?} moved {moved}");
        }
    }

    #[test]
    fn links_pull_their_nodes_together() {
        let (nodes, links) = graph();
        let mut l = Layout::default();
        l.sync(&nodes, ROOM);
        l.settle(&links, 2000);
        for (from, to) in [(hub("api"), agent("c1")), (agent("c3"), file("c3", "f2.rs"))] {
            let d = dist(l.pos(&from).unwrap(), l.pos(&to).unwrap());
            assert!(d < 220.0, "{from:?} to {to:?}: {d}");
        }
    }
}
