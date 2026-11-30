//! Immutable, exact JSON inspection. Preparation/search run on one latest-only worker.
//! Renderers consume cached visible node indices; no parsed floating-point values exist.
use std::{
    ops::Range,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

pub const MAX_SOURCE: usize = 16 * 1024 * 1024;
pub const MAX_NODES: usize = 8192;
pub const MAX_DEPTH: usize = 64;
const MAX_DERIVED: usize = 2 * 1024 * 1024;
const MAX_MATCHES: usize = 1000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Object,
    Array,
    String,
    Number,
    Bool,
    Null,
}
impl Kind {
    pub fn container(self) -> bool {
        matches!(self, Self::Object | Self::Array)
    }
}
#[derive(Debug)]
pub struct Node {
    pub parent: Option<usize>,
    pub depth: usize,
    pub kind: Kind,
    pub label: String,
    pub summary: String,
    pub children: usize,
    /// Exclusive end of this node's retained preorder subtree.
    pub subtree_end: usize,
    pub limited: bool,
    value: Range<usize>,
    key: Option<Range<usize>>,
    index: usize,
}
#[derive(Debug)]
pub struct Model {
    pub source: Arc<str>,
    pub nodes: Vec<Node>,
    pub limited: bool,
}
impl Model {
    pub fn value(&self, node: usize) -> Option<&str> {
        self.nodes.get(node).map(|n| &self.source[n.value.clone()])
    }
    /// RFC 6901 JSON Pointer. Empty string identifies the root; never return a truncated path.
    pub fn copy_path(&self, node: usize) -> Result<String, String> {
        let mut segments = Vec::new();
        let mut current = self.nodes.get(node).ok_or("No selected JSON node")?;
        let mut bytes = 0usize;
        while let Some(parent) = current.parent {
            let segment = if let Some(key) = &current.key {
                if key.len() > 16 * 1024 {
                    return Err("Field name exceeds the 16 KiB path-copy limit".into());
                }
                let decoded: String = serde_json::from_str(&self.source[key.clone()])
                    .map_err(|_| "Invalid field name")?;
                decoded.replace('~', "~0").replace('/', "~1")
            } else {
                current.index.to_string()
            };
            bytes = bytes.saturating_add(segment.len() + 1);
            if bytes > 64 * 1024 {
                return Err("JSON pointer exceeds the 64 KiB path-copy limit".into());
            }
            segments.push(segment);
            current = &self.nodes[parent];
        }
        let mut path = String::with_capacity(bytes);
        for segment in segments.iter().rev() {
            path.push('/');
            path.push_str(segment);
        }
        Ok(path)
    }
}
fn snippet(text: &str, count: usize) -> String {
    let mut chars = text.chars();
    let mut result: String = chars.by_ref().take(count).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result.shrink_to_fit();
    result
}
struct Parser<'a, F> {
    text: &'a str,
    pos: usize,
    nodes: Vec<Node>,
    bytes: usize,
    limited: bool,
    cancelled: F,
}
impl<F: Fn() -> bool> Parser<'_, F> {
    fn check(&self) -> Result<(), String> {
        if (self.cancelled)() {
            Err("Cancelled".into())
        } else {
            Ok(())
        }
    }
    fn ws(&mut self) -> Result<(), String> {
        while self
            .text
            .as_bytes()
            .get(self.pos)
            .is_some_and(u8::is_ascii_whitespace)
        {
            if self.pos.is_multiple_of(4096) {
                self.check()?;
            }
            self.pos += 1;
        }
        Ok(())
    }
    fn string_end(&mut self) -> Result<(), String> {
        self.pos += 1;
        while let Some(&byte) = self.text.as_bytes().get(self.pos) {
            if self.pos % 4096 < 2 {
                self.check()?;
            }
            self.pos += 1;
            if byte == b'"' {
                return Ok(());
            }
            if byte == b'\\' {
                self.pos += 1;
            }
        }
        Err("Unterminated JSON string".into())
    }
    fn skip(&mut self) -> Result<(), String> {
        self.ws()?;
        let mut depth = 0usize;
        while let Some(&byte) = self.text.as_bytes().get(self.pos) {
            if self.pos % 4096 < 2 {
                self.check()?;
            }
            match byte {
                b'"' => {
                    self.string_end()?;
                    if depth == 0 {
                        return Ok(());
                    }
                    continue;
                }
                b'{' | b'[' => depth += 1,
                b'}' | b']' if depth == 0 => return Ok(()),
                b'}' | b']' => {
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        return Ok(());
                    }
                    continue;
                }
                b',' if depth == 0 => return Ok(()),
                b' ' | b'\n' | b'\r' | b'\t' if depth == 0 => return Ok(()),
                _ => (),
            }
            self.pos += 1;
        }
        Ok(())
    }
    fn node(
        &mut self,
        parent: Option<usize>,
        key: Option<Range<usize>>,
        index: usize,
        depth: usize,
    ) -> Result<Option<usize>, String> {
        self.check()?;
        self.ws()?;
        let start = self.pos;
        let kind = match self.text.as_bytes()[start] {
            b'{' => Kind::Object,
            b'[' => Kind::Array,
            b'"' => Kind::String,
            b't' | b'f' => Kind::Bool,
            b'n' => Kind::Null,
            _ => Kind::Number,
        };
        let label = key.as_ref().map_or_else(
            || {
                if parent.is_none() {
                    "$".into()
                } else {
                    format!("[{index}]")
                }
            },
            |r| snippet(&self.text[r.clone()], 128),
        );
        // Reserve bounded display strings before retaining another node.
        let cost = label.capacity() + 3;
        if self.nodes.len() >= MAX_NODES || self.bytes.saturating_add(cost) > MAX_DERIVED {
            self.limited = true;
            self.skip()?;
            return Ok(None);
        }
        self.bytes += cost;
        let id = self.nodes.len();
        self.nodes.push(Node {
            parent,
            depth,
            kind,
            label,
            summary: String::new(),
            children: 0,
            subtree_end: id + 1,
            limited: false,
            value: start..start,
            key,
            index,
        });
        if kind.container() && depth >= MAX_DEPTH {
            self.limited = true;
            self.nodes[id].limited = true;
            self.skip()?;
        } else if kind.container() {
            self.pos += 1;
            self.ws()?;
            let close = if kind == Kind::Object { b'}' } else { b']' };
            let mut index = 0;
            while self.text.as_bytes()[self.pos] != close {
                self.ws()?;
                let key = if kind == Kind::Object {
                    let begin = self.pos;
                    self.string_end()?;
                    let range = begin..self.pos;
                    self.ws()?;
                    self.pos += 1;
                    Some(range)
                } else {
                    None
                };
                if self.node(Some(id), key, index, depth + 1)?.is_none() {
                    self.nodes[id].limited = true;
                }
                index += 1;
                self.ws()?;
                if self.text.as_bytes()[self.pos] == b',' {
                    self.pos += 1;
                    self.ws()?;
                }
            }
            self.nodes[id].children = index;
            self.pos += 1;
        } else {
            self.skip()?;
        }
        self.nodes[id].value.end = self.pos;
        self.nodes[id].subtree_end = self.nodes.len();
        let summary = if kind.container() {
            if self.nodes[id].limited {
                "Partial tree · full JSON preserved".into()
            } else {
                format!(
                    "{} {}",
                    self.nodes[id].children,
                    if kind == Kind::Object {
                        "fields"
                    } else {
                        "items"
                    }
                )
            }
        } else {
            snippet(&self.text[start..self.pos], 160)
        };
        if self
            .bytes
            .saturating_add(summary.capacity().saturating_sub(3))
            <= MAX_DERIVED
        {
            self.bytes += summary.capacity().saturating_sub(3);
            self.nodes[id].summary = summary;
        } else {
            self.limited = true;
            self.nodes[id].limited = true;
            self.nodes[id].summary = "…".into();
        }
        Ok(Some(id))
    }
}
pub fn prepare(source: Arc<str>, cancelled: impl Fn() -> bool) -> Result<Arc<Model>, String> {
    use serde::Deserialize;
    if source.len() > MAX_SOURCE {
        return Err("JSON exceeds the 16 MiB inspection limit".into());
    }
    if cancelled() {
        return Err("Cancelled".into());
    }
    // IgnoredAny validates grammar without converting numeric literals to machine numbers.
    let mut validator = serde_json::Deserializer::from_str(&source);
    serde::de::IgnoredAny::deserialize(&mut validator)
        .map_err(|e| format!("Invalid JSON at line {}, column {}", e.line(), e.column()))?;
    validator.end().map_err(|_| "Unexpected text after JSON")?;
    let mut parser = Parser {
        text: &source,
        pos: 0,
        nodes: Vec::with_capacity(MAX_NODES),
        bytes: MAX_NODES
            * (std::mem::size_of::<Node>()
                + 2 * std::mem::size_of::<usize>()
                + std::mem::size_of::<bool>())
            + MAX_MATCHES * std::mem::size_of::<usize>(),
        limited: false,
        cancelled,
    };
    parser.node(None, None, 0, 0)?;
    let Parser { nodes, limited, .. } = parser;
    Ok(Arc::new(Model {
        source,
        nodes,
        limited,
    }))
}

/// UI-only state. Cached rows are rebuilt on a fold/reveal action, never on every frame.
pub struct ViewState {
    expanded: Vec<bool>,
    visible: Vec<usize>,
    positions: Vec<usize>,
}
impl ViewState {
    pub fn new(model: &Model) -> Self {
        let mut state = Self {
            expanded: vec![false; model.nodes.len()],
            visible: Vec::with_capacity(model.nodes.len()),
            positions: vec![usize::MAX; model.nodes.len()],
        };
        if !state.expanded.is_empty() {
            state.expanded[0] = true;
        }
        state.rebuild(model);
        state
    }
    pub fn visible(&self) -> &[usize] {
        &self.visible
    }
    pub fn row(&self, node: usize) -> Option<usize> {
        self.positions
            .get(node)
            .copied()
            .filter(|row| *row != usize::MAX)
    }
    pub fn expanded(&self, node: usize) -> bool {
        self.expanded.get(node).copied().unwrap_or(false)
    }
    pub fn toggle(&mut self, model: &Model, node: usize) {
        if model.nodes.get(node).is_some_and(|n| n.kind.container())
            && let Some(open) = self.expanded.get_mut(node)
        {
            *open = !*open;
            self.rebuild(model);
        }
    }
    pub fn reveal(&mut self, model: &Model, node: usize) -> Option<usize> {
        let mut parent = model.nodes.get(node)?.parent;
        while let Some(id) = parent {
            self.expanded[id] = true;
            parent = model.nodes[id].parent;
        }
        self.rebuild(model);
        self.row(node)
    }
    fn rebuild(&mut self, model: &Model) {
        self.visible.clear();
        self.positions.fill(usize::MAX);
        let mut id = 0;
        while id < model.nodes.len() {
            self.positions[id] = self.visible.len();
            self.visible.push(id);
            id = if self.expanded[id] {
                id + 1
            } else {
                model.nodes[id].subtree_end
            };
        }
    }
}
#[derive(Debug)]
pub struct Matches {
    pub nodes: Vec<usize>,
    pub limited: bool,
}
/// Search exact JSON lexemes (including escapes), ASCII case-insensitively. No query allocation per node.
pub fn search(model: &Model, query: &str, cancelled: impl Fn() -> bool) -> Result<Matches, String> {
    if query.len() > 1024 {
        return Err("Search is limited to 1 KiB".into());
    }
    let mut result = Matches {
        nodes: Vec::with_capacity(MAX_MATCHES),
        limited: model.limited,
    };
    if query.is_empty() {
        return Ok(result);
    }
    // KMP keeps adversarial repeated-prefix searches linear in input size.
    let needle: Vec<u8> = query
        .bytes()
        .map(|byte| byte.to_ascii_lowercase())
        .collect();
    let mut prefix = vec![0; needle.len()];
    for i in 1..needle.len() {
        let mut j = prefix[i - 1];
        while j > 0 && needle[i] != needle[j] {
            j = prefix[j - 1];
        }
        if needle[i] == needle[j] {
            j += 1;
        }
        prefix[i] = j;
    }
    let contains = |text: &str| -> Result<bool, String> {
        let mut matched = 0;
        for (index, byte) in text.bytes().enumerate() {
            if index % 4096 == 0 && cancelled() {
                return Err("Cancelled".into());
            }
            let byte = byte.to_ascii_lowercase();
            while matched > 0 && byte != needle[matched] {
                matched = prefix[matched - 1];
            }
            if byte == needle[matched] {
                matched += 1;
            }
            if matched == needle.len() {
                return Ok(true);
            }
        }
        Ok(false)
    };
    for (id, node) in model.nodes.iter().enumerate() {
        if cancelled() {
            return Err("Cancelled".into());
        }
        let key_matches = match &node.key {
            Some(key) => contains(&model.source[key.clone()])?,
            None => false,
        };
        if key_matches || (!node.kind.container() && contains(&model.source[node.value.clone()])?) {
            if result.nodes.len() == MAX_MATCHES {
                result.limited = true;
                break;
            }
            result.nodes.push(id);
        }
    }
    Ok(result)
}

pub enum Output {
    Prepared(Result<Arc<Model>, String>),
    Found(Result<Matches, String>),
}
pub struct Reply {
    pub generation: u64,
    pub output: Output,
}
enum Task {
    Prepare(Arc<str>),
    Search(Arc<Model>, String),
}
#[derive(Default)]
struct Slots {
    pending: Option<(u64, Task)>,
    reply: Option<Reply>,
    closed: bool,
}
struct Shared {
    slots: Mutex<Slots>,
    ready: Condvar,
    generation: AtomicU64,
}
/// One active job, one replaceable pending job, one replaceable reply. Drop never joins on the UI.
pub struct Worker {
    shared: Arc<Shared>,
}
impl Worker {
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            slots: Mutex::new(Slots::default()),
            ready: Condvar::new(),
            generation: AtomicU64::new(0),
        });
        let worker = shared.clone();
        std::thread::spawn(move || {
            loop {
                let (generation, task) = {
                    let mut slots = worker.slots.lock().unwrap();
                    while slots.pending.is_none() && !slots.closed {
                        slots = worker.ready.wait(slots).unwrap();
                    }
                    if slots.closed {
                        return;
                    }
                    slots.pending.take().unwrap()
                };
                let cancelled = || worker.generation.load(Ordering::Relaxed) != generation;
                let output = match task {
                    Task::Prepare(source) => Output::Prepared(prepare(source, cancelled)),
                    Task::Search(model, query) => Output::Found(search(&model, &query, cancelled)),
                };
                let mut slots = worker.slots.lock().unwrap();
                if !slots.closed && !cancelled() {
                    slots.reply = Some(Reply { generation, output });
                    drop(slots);
                    wake();
                }
            }
        });
        Self { shared }
    }
    fn submit(&self, task: Task) -> u64 {
        let mut slots = self.shared.slots.lock().unwrap();
        let generation = self.shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
        slots.pending = Some((generation, task));
        slots.reply = None;
        self.shared.ready.notify_one();
        generation
    }
    pub fn prepare(&self, source: Arc<str>) -> u64 {
        self.submit(Task::Prepare(source))
    }
    pub fn search(&self, model: Arc<Model>, query: String) -> u64 {
        self.submit(Task::Search(model, query))
    }
    pub fn poll(&self) -> Option<Reply> {
        self.shared.slots.lock().unwrap().reply.take()
    }
    pub fn cancel(&self) {
        let mut slots = self.shared.slots.lock().unwrap();
        self.shared.generation.fetch_add(1, Ordering::Relaxed);
        slots.pending = None;
        slots.reply = None;
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel();
        self.shared.slots.lock().unwrap().closed = true;
        self.shared.ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    fn model(text: &str) -> Arc<Model> {
        prepare(Arc::from(text), || false).unwrap()
    }
    #[test]
    fn exact_values_paths_folding_and_reveal() {
        let model = model(
            r#"{"a/b~c":[18446744073709551616123456789,{"\u006b":"\u0061","decimal":1.234567890123456789e400}],"empty":{},"null":null}"#,
        );
        assert_eq!(model.value(2), Some("18446744073709551616123456789"));
        assert_eq!(model.value(5), Some("1.234567890123456789e400"));
        assert_eq!(model.copy_path(4).unwrap(), "/a~1b~0c/1/k");
        assert_eq!(model.copy_path(0).unwrap(), "");
        assert_eq!(model.copy_path(2).unwrap(), "/a~1b~0c/0");
        assert_eq!(model.value(6), Some("{}"));
        let mut view = ViewState::new(&model);
        assert_eq!(view.visible(), [0, 1, 6, 7]);
        assert_eq!(view.reveal(&model, 5), Some(5));
        assert!(view.expanded(1) && view.expanded(3));
        view.toggle(&model, 1);
        assert_eq!(view.visible(), [0, 1, 6, 7]);
        view.toggle(&model, 0);
        assert_eq!(view.visible(), [0]);
        assert_eq!(search(&model, "DECIMAL", || false).unwrap().nodes, [5]);
        assert_eq!(search(&model, "\\u0061", || false).unwrap().nodes, [4]);
    }
    #[test]
    fn bounds_preserve_whole_source_and_reject_malformed_json() {
        let source: Arc<str> = Arc::from(format!("[{}]", vec!["1"; MAX_NODES + 50].join(",")));
        let model = prepare(source.clone(), || false).unwrap();
        assert!(model.limited);
        assert!(model.nodes.len() <= MAX_NODES);
        assert_eq!(model.value(0), Some(source.as_ref()));
        let retained = model.nodes.capacity() * std::mem::size_of::<Node>()
            + model
                .nodes
                .iter()
                .map(|n| n.label.capacity() + n.summary.capacity())
                .sum::<usize>()
            + MAX_NODES * (2 * std::mem::size_of::<usize>() + std::mem::size_of::<bool>())
            + MAX_MATCHES * std::mem::size_of::<usize>();
        assert!(retained <= MAX_DERIVED, "{retained}");
        let matches = search(&model, "1", || false).unwrap();
        assert!(matches.limited);
        assert_eq!(matches.nodes.len(), MAX_MATCHES);
        let nested = format!("{}0{}", "[".repeat(80), "]".repeat(80));
        let model = prepare(Arc::from(nested.as_str()), || false).unwrap();
        assert!(model.limited);
        assert!(model.nodes.iter().all(|n| n.depth <= MAX_DEPTH));
        assert_eq!(model.value(0), Some(nested.as_str()));
        for invalid in ["", "{", "[1,]", "{\"x\":NaN}", "1 2", "\"bad\\x\""] {
            assert!(prepare(Arc::from(invalid), || false).is_err(), "{invalid}");
        }
        assert!(prepare(Arc::from(" ".repeat(MAX_SOURCE + 1)), || false).is_err());
        let huge_key = format!(r#"{{"{}":1}}"#, "x".repeat(17000));
        assert!(
            prepare(Arc::from(huge_key), || false)
                .unwrap()
                .copy_path(1)
                .is_err()
        );
    }
    #[test]
    fn parsing_and_search_cancel_at_bounded_work_intervals() {
        use std::cell::Cell;
        let count = Cell::new(0usize);
        let source = format!("[{}]", vec!["1"; 5000].join(","));
        let result = prepare(Arc::from(source), || {
            count.set(count.get() + 1);
            count.get() > 20
        });
        assert_eq!(result.unwrap_err(), "Cancelled");
        let count = Cell::new(0usize);
        let escaped = format!("\"{}\"", "\\\\".repeat(100_000));
        assert_eq!(
            prepare(Arc::from(escaped), || {
                count.set(count.get() + 1);
                count.get() > 4
            })
            .unwrap_err(),
            "Cancelled"
        );
        let model = model(&format!("\"{}\"", "a".repeat(1_000_000)));
        let count = Cell::new(0usize);
        assert_eq!(
            search(&model, "aaaaab", || {
                count.set(count.get() + 1);
                count.get() > 4
            })
            .unwrap_err(),
            "Cancelled"
        );
        assert!(search(&model, &"x".repeat(1025), || false).is_err());
    }
    #[test]
    fn worker_discards_stale_generations_and_has_bounded_slots() {
        let worker = Worker::new(|| {});
        let large: Arc<str> = Arc::from(format!("[{}]", vec!["1"; 100_000].join(",")));
        for _ in 0..100 {
            worker.prepare(large.clone());
        }
        let expected = worker.prepare(Arc::from("{\"latest\":1.234567890123456789e400}"));
        let deadline = Instant::now() + Duration::from_secs(5);
        let reply = loop {
            if let Some(reply) = worker.poll() {
                break reply;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(reply.generation, expected);
        let Output::Prepared(Ok(model)) = reply.output else {
            panic!("expected prepared model");
        };
        assert_eq!(model.value(1), Some("1.234567890123456789e400"));
        let expected = worker.search(model, "latest".into());
        let reply = loop {
            if let Some(reply) = worker.poll() {
                break reply;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(reply.generation, expected);
        let Output::Found(Ok(matches)) = reply.output else {
            panic!("expected search reply");
        };
        assert_eq!(matches.nodes, [1]);
        worker.prepare(large);
        worker.cancel();
        assert!(worker.poll().is_none());
        let start = Instant::now();
        drop(worker);
        assert!(start.elapsed() < Duration::from_millis(50));
    }
}
