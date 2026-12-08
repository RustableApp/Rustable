//! Opt-in Vim-style modal editing for the SQL query editor.
//!
//! [`Vim::drive`] runs before the editor's `TextEdit` each frame while it has
//! focus. Normal and visual mode consume plain keystrokes; insert mode passes
//! everything except Escape through, so typing, completion and auto-indent are
//! unchanged. Command and Alt shortcuts always reach the rest of the app, so
//! Command+Enter runs a query in every mode.
//!
//! The engine edits byte offsets on the query text and records checkpoints in
//! the editor's own undo history, so `u`, Ctrl+R and Command+Z share one
//! timeline. Work happens only on keystrokes, never on idle frames.
use eframe::egui;
use std::ops::Range;

/// Repeat counts beyond this are clamped; pasted text is capped separately.
const MAX_COUNT: usize = 9_999;
const MAX_PASTE_BYTES: usize = 16 << 20;
/// Inserted text above this size is not retained for `.` repeat.
const MAX_REPEAT_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    Visual,
    VisualLine,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Insert => "INSERT",
            Self::Visual => "VISUAL",
            Self::VisualLine => "VISUAL LINE",
        }
    }
    fn visual(self) -> bool {
        matches!(self, Self::Visual | Self::VisualLine)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Escape,
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Redo,
    SelectAll,
}

/// Search request for the editor's find bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
    Open,
    Next,
    Previous,
}

/// Undo storage. The editor implementation wraps egui's `TextEditUndoer`.
pub trait History {
    fn checkpoint(&mut self, text: &str, cursor: usize);
    /// Restore the previous (or, with `redo`, next) state. Returns false when
    /// there is nothing to restore.
    fn restore(&mut self, text: &mut String, cursor: &mut usize, redo: bool) -> bool;
}

pub struct Buffer<'a> {
    pub text: &'a mut String,
    /// Byte offset of the cursor; always on a char boundary.
    pub cursor: usize,
    /// Byte offset of the visual-mode anchor.
    pub anchor: usize,
    pub changed: bool,
    pub search: Option<Search>,
    history: &'a mut dyn History,
    checkpointed: bool,
}

impl<'a> Buffer<'a> {
    pub fn new(text: &'a mut String, cursor: usize, history: &'a mut dyn History) -> Self {
        let cursor = floor_boundary(text, cursor);
        Self {
            text,
            cursor,
            anchor: cursor,
            changed: false,
            search: None,
            history,
            checkpointed: false,
        }
    }

    fn replace(&mut self, range: Range<usize>, with: &str) {
        if range.is_empty() && with.is_empty() {
            return;
        }
        if !self.checkpointed {
            self.history.checkpoint(self.text, self.cursor);
            self.checkpointed = true;
        }
        self.text.replace_range(range, with);
        self.changed = true;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    LineStart,
    FirstNonBlank,
    LineEnd,
    NextLine,
    PrevLine,
    WordStart {
        big: bool,
    },
    WordBack {
        big: bool,
    },
    WordEnd {
        big: bool,
    },
    FileStart,
    FileEnd,
    ParagraphNext,
    ParagraphBack,
    MatchPair,
    Find {
        target: char,
        forward: bool,
        till: bool,
    },
    RepeatFind {
        reverse: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Object {
    Word { big: bool },
    Quote(char),
    Pair(char, char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
    Lower,
    Upper,
    ToggleCase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Motion(Motion),
    Object(Object, bool),
    Lines,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InsertAt {
    Before,
    After,
    LineStart,
    LineEnd,
    Below,
    Above,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    Move(Motion),
    Operate(Op, Target),
    Replace(char),
    ToggleChar,
    Paste { before: bool },
    Join,
    Insert(InsertAt),
    Undo,
    Redo,
    Repeat,
    Visual(Mode),
    Search(Search),
    // Visual mode only.
    VisualOp(Op),
    VisualObject(Object, bool),
    VisualSwap,
    VisualJoin,
    ExitVisual,
}

enum Step<T> {
    Incomplete,
    Invalid,
    Done(T),
}

#[derive(Clone, Default)]
struct Register {
    text: String,
    linewise: bool,
}

#[derive(Clone)]
struct Change {
    keys: Vec<Key>,
    inserted: Option<String>,
}

#[derive(Default)]
pub struct Vim {
    pub mode: Mode,
    pending: Vec<Key>,
    /// Sticky character column for vertical motions.
    column: Option<usize>,
    register: Register,
    last_find: Option<(char, bool, bool)>,
    last_change: Option<Change>,
    /// Keys of the command that opened the current insert session.
    recording: Option<Vec<Key>>,
    /// Insert start offset and the length of text after it.
    insert_origin: Option<(usize, usize)>,
    replaying: bool,
    /// Visual anchor and cursor as character indices (egui's unit).
    visual: (usize, usize),
    /// Character selection last written to the editor, to detect mouse changes.
    shown: Option<(usize, usize)>,
    /// Frames during which a search selection collapses to a normal-mode caret.
    collapse_selection: u8,
    /// Events after an insert-mode Escape that follow same-frame typing.
    deferred: Vec<egui::Event>,
}

impl Vim {
    /// Keys typed so far for an incomplete command, e.g. `d2`.
    pub fn pending(&self) -> String {
        self.pending
            .iter()
            .map(|key| match key {
                Key::Char(c) => *c,
                _ => '·',
            })
            .collect()
    }

    /// Drop transient input state while the editor is unfocused.
    pub fn idle(&mut self) {
        self.pending.clear();
        self.deferred.clear();
    }

    pub fn key(&mut self, buf: &mut Buffer, key: Key) {
        if self.mode == Mode::Insert {
            if key == Key::Escape {
                self.leave_insert(buf);
            }
            return;
        }
        if key == Key::SelectAll {
            self.pending.clear();
            self.column = None;
            if buf.text.is_empty() {
                self.mode = Mode::Normal;
                buf.anchor = 0;
                buf.cursor = 0;
            } else {
                self.mode = Mode::Visual;
                buf.anchor = 0;
                buf.cursor = prev(buf.text, buf.text.len());
            }
            return;
        }
        self.pending.push(key);
        match parse(&self.pending, self.mode.visual()) {
            Step::Incomplete => {}
            Step::Invalid => self.pending.clear(),
            Step::Done((count, cmd)) => {
                let keys = std::mem::take(&mut self.pending);
                if !self.replaying {
                    buf.checkpointed = false;
                }
                self.run(buf, count, cmd, keys);
            }
        }
    }

    fn run(&mut self, buf: &mut Buffer, count: Option<usize>, cmd: Cmd, keys: Vec<Key>) {
        let n = count.unwrap_or(1);
        let sticky = matches!(cmd, Cmd::Move(Motion::Up | Motion::Down));
        if !sticky {
            self.column = None;
        }
        match cmd {
            Cmd::Move(motion) => {
                if let Some((target, _)) = self.motion(buf, motion, count, false) {
                    buf.cursor = clamp(buf.text, target);
                }
                if motion == Motion::LineEnd {
                    self.column = Some(usize::MAX);
                }
            }
            Cmd::Operate(op, target) => {
                let before = buf.text.len();
                self.operate(buf, op, target, count);
                if op != Op::Yank && op != Op::Change && buf.text.len() != before
                    || matches!(op, Op::Indent | Op::Outdent)
                {
                    self.remember(keys.clone(), None);
                }
                if op == Op::Change {
                    self.enter_insert(buf, keys);
                }
            }
            Cmd::Replace(with) => {
                let s = buf.text.as_str();
                let end = advance(s, buf.cursor, n);
                let le = line_end(s, buf.cursor);
                if end <= le && s[buf.cursor..end].chars().count() == n {
                    let replaced: String = std::iter::repeat_n(with, n).collect();
                    let start = buf.cursor;
                    buf.replace(start..end, &replaced);
                    buf.cursor = prev(buf.text, start + replaced.len());
                    self.remember(keys, None);
                }
            }
            Cmd::ToggleChar => {
                let s = buf.text.as_str();
                let end = advance(s, buf.cursor, n).min(line_end(s, buf.cursor));
                let toggled = toggle_case(&s[buf.cursor..end]);
                let start = buf.cursor;
                buf.replace(start..end, &toggled);
                buf.cursor = start + toggled.len();
                self.remember(keys, None);
            }
            Cmd::Paste { before } => {
                self.paste(buf, before, n);
                self.remember(keys, None);
            }
            Cmd::Join => {
                join(buf, n.max(2) - 1);
                self.remember(keys, None);
            }
            Cmd::Insert(at) => {
                self.open_insert(buf, at);
                self.enter_insert(buf, keys);
            }
            Cmd::Undo | Cmd::Redo => {
                for _ in 0..n {
                    if !buf
                        .history
                        .restore(buf.text, &mut buf.cursor, cmd == Cmd::Redo)
                    {
                        break;
                    }
                    buf.changed = true;
                }
                buf.cursor = floor_boundary(buf.text, buf.cursor);
            }
            Cmd::Repeat => self.repeat(buf, count),
            Cmd::Visual(mode) => {
                if self.mode == mode {
                    self.mode = Mode::Normal;
                } else {
                    if !self.mode.visual() {
                        buf.anchor = buf.cursor;
                    }
                    self.mode = mode;
                }
            }
            Cmd::Search(search) => {
                buf.search = Some(search);
                if search != Search::Open {
                    // The find bar selects the match on the next frame.
                    self.collapse_selection = 2;
                }
            }
            Cmd::VisualOp(op) => {
                let (range, linewise) = self.visual_range(buf);
                self.mode = Mode::Normal;
                self.apply(buf, op, range, linewise);
                if op == Op::Change {
                    self.enter_insert(buf, Vec::new());
                    self.recording = None;
                }
            }
            Cmd::VisualObject(object, around) => {
                if let Some(range) = object_range(buf.text, buf.cursor, object, around)
                    && !range.is_empty()
                {
                    buf.anchor = range.start;
                    buf.cursor = prev(buf.text, range.end);
                    if self.mode == Mode::VisualLine {
                        self.mode = Mode::Visual;
                    }
                }
            }
            Cmd::VisualSwap => std::mem::swap(&mut buf.anchor, &mut buf.cursor),
            Cmd::VisualJoin => {
                let s = buf.text.as_str();
                let (a, b) = sorted(buf.anchor, buf.cursor);
                let lines = s[a..b].matches('\n').count();
                buf.cursor = a;
                join(buf, lines.max(1));
                self.mode = Mode::Normal;
            }
            Cmd::ExitVisual => self.mode = Mode::Normal,
        }
        if self.mode == Mode::Normal {
            buf.cursor = clamp(buf.text, buf.cursor);
        } else if self.mode.visual() {
            buf.cursor = floor_boundary(buf.text, buf.cursor);
            buf.anchor = floor_boundary(buf.text, buf.anchor);
        }
    }

    fn remember(&mut self, keys: Vec<Key>, inserted: Option<String>) {
        if !self.replaying && !keys.is_empty() {
            self.last_change = Some(Change { keys, inserted });
        }
    }

    fn enter_insert(&mut self, buf: &Buffer, keys: Vec<Key>) {
        self.mode = Mode::Insert;
        self.recording = (!self.replaying).then_some(keys);
        self.insert_origin = Some((buf.cursor, buf.text.len() - buf.cursor));
    }

    fn leave_insert(&mut self, buf: &mut Buffer) {
        if let (Some(keys), Some((start, suffix))) =
            (self.recording.take(), self.insert_origin.take())
        {
            let end = buf.text.len().saturating_sub(suffix);
            let inserted = (buf.cursor == end
                && start <= end
                && end - start <= MAX_REPEAT_BYTES
                && buf.text.is_char_boundary(start)
                && buf.text.is_char_boundary(end))
            .then(|| buf.text[start..end].to_owned());
            if inserted.is_some() && !keys.is_empty() {
                self.last_change = Some(Change { keys, inserted });
            }
        }
        self.insert_origin = None;
        self.mode = Mode::Normal;
        if buf.cursor > line_start(buf.text, buf.cursor) {
            buf.cursor = prev(buf.text, buf.cursor);
        }
    }

    fn repeat(&mut self, buf: &mut Buffer, count: Option<usize>) {
        let Some(change) = self.last_change.clone() else {
            return;
        };
        let mut keys = change.keys;
        if let Some(count) = count {
            let digits = keys
                .iter()
                .take_while(|k| matches!(k, Key::Char(c) if c.is_ascii_digit()))
                .count();
            keys.splice(..digits, count.to_string().chars().map(Key::Char));
        }
        self.replaying = true;
        for key in keys {
            self.key(buf, key);
        }
        if self.mode == Mode::Insert {
            if let Some(text) = &change.inserted {
                let at = buf.cursor;
                buf.replace(at..at, text);
                buf.cursor = at + text.len();
            }
            self.leave_insert(buf);
        }
        self.replaying = false;
    }

    fn open_insert(&mut self, buf: &mut Buffer, at: InsertAt) {
        let s = buf.text.as_str();
        let p = buf.cursor;
        match at {
            InsertAt::Before => {}
            InsertAt::After => {
                if p < line_end(s, p) {
                    buf.cursor = next(s, p);
                }
            }
            InsertAt::LineStart => buf.cursor = first_non_blank(s, p),
            InsertAt::LineEnd => buf.cursor = line_end(s, p),
            InsertAt::Below => {
                let le = line_end(s, p);
                let inserted = format!("\n{}", indentation(s, p));
                buf.replace(le..le, &inserted);
                buf.cursor = le + inserted.len();
            }
            InsertAt::Above => {
                let ls = line_start(s, p);
                let indent = indentation(s, p).to_owned();
                buf.replace(ls..ls, &format!("{indent}\n"));
                buf.cursor = ls + indent.len();
            }
        }
    }

    fn visual_range(&self, buf: &Buffer) -> (Range<usize>, bool) {
        let s = buf.text.as_str();
        let (a, b) = sorted(buf.anchor, buf.cursor);
        if self.mode == Mode::VisualLine {
            (line_start(s, a)..line_end(s, b), true)
        } else {
            (a..next(s, b), false)
        }
    }

    fn operate(&mut self, buf: &mut Buffer, op: Op, target: Target, count: Option<usize>) {
        let s = buf.text.as_str();
        let p = buf.cursor;
        let (range, linewise) = match target {
            Target::Lines => {
                let mut end = line_end(s, p);
                for _ in 1..count.unwrap_or(1) {
                    if end >= s.len() {
                        break;
                    }
                    end = line_end(s, end + 1);
                }
                (line_start(s, p)..end, true)
            }
            Target::Object(object, around) => match object_range(s, p, object, around) {
                Some(range) => (range, false),
                None => return,
            },
            Target::Motion(Motion::WordStart { big })
                if op == Op::Change && ch(s, p).is_some_and(|c| !c.is_whitespace()) =>
            {
                // `cw` on a word changes to the end of the word, like `ce`.
                let mut end = run_end(s, p, big);
                for _ in 1..count.unwrap_or(1) {
                    end = word_end(s, end, big);
                }
                (p..next(s, end), false)
            }
            Target::Motion(motion) => {
                let Some((target, kind)) = self.motion(buf, motion, count, true) else {
                    return;
                };
                let s = buf.text.as_str();
                let (a, mut b) = sorted(p, target);
                match kind {
                    Kind::Linewise => (line_start(s, a)..line_end(s, b), true),
                    Kind::Inclusive => (a..next(s, b), false),
                    Kind::Exclusive => {
                        // An exclusive motion ending at the start of a later
                        // line stops at the end of the previous line.
                        if b > a && s.as_bytes()[b - 1] == b'\n' && line_start(s, a) < b - 1 {
                            b -= 1;
                        }
                        (a..b, false)
                    }
                }
            }
        };
        self.apply(buf, op, range, linewise);
    }

    fn apply(&mut self, buf: &mut Buffer, op: Op, range: Range<usize>, linewise: bool) {
        let s = buf.text.as_str();
        let p = buf.cursor;
        let len = s.len();
        let yank = |s: &str| Register {
            text: if linewise {
                format!("{}\n", &s[range.clone()])
            } else {
                s[range.clone()].to_owned()
            },
            linewise,
        };
        match op {
            Op::Yank => {
                self.register = yank(s);
                buf.cursor = if !linewise {
                    range.start
                } else if range.start < line_start(s, p) {
                    first_non_blank(s, range.start)
                } else {
                    p
                };
            }
            Op::Delete => {
                self.register = yank(s);
                let deleted = if !linewise {
                    range.clone()
                } else if range.end < len {
                    range.start..range.end + 1
                } else if range.start > 0 {
                    range.start - 1..range.end
                } else {
                    range.clone()
                };
                buf.replace(deleted.clone(), "");
                let s = buf.text.as_str();
                buf.cursor = if linewise {
                    first_non_blank(s, deleted.start.min(s.len()))
                } else {
                    deleted.start
                };
            }
            Op::Change => {
                self.register = yank(s);
                let start = if linewise {
                    first_non_blank(s, range.start)
                } else {
                    range.start
                };
                buf.replace(start..range.end, "");
                buf.cursor = start;
            }
            Op::Indent | Op::Outdent => {
                let start = line_start(s, range.start);
                let last = if !linewise && range.end > range.start {
                    prev(s, range.end)
                } else {
                    range.end
                };
                let end = line_end(s, last.max(start));
                let block: Vec<String> = s[start..end]
                    .split('\n')
                    .map(|line| {
                        if op == Op::Indent {
                            if line.is_empty() {
                                String::new()
                            } else {
                                format!("\t{line}")
                            }
                        } else if let Some(rest) = line.strip_prefix('\t') {
                            rest.to_owned()
                        } else {
                            let spaces = line.bytes().take(4).take_while(|b| *b == b' ').count();
                            line[spaces..].to_owned()
                        }
                    })
                    .collect();
                buf.replace(start..end, &block.join("\n"));
                buf.cursor = first_non_blank(buf.text, start);
            }
            Op::Lower | Op::Upper | Op::ToggleCase => {
                let source = &s[range.clone()];
                let mapped = match op {
                    Op::Lower => source.to_lowercase(),
                    Op::Upper => source.to_uppercase(),
                    _ => toggle_case(source),
                };
                buf.replace(range.clone(), &mapped);
                buf.cursor = range.start;
            }
        }
    }

    fn paste(&mut self, buf: &mut Buffer, before: bool, count: usize) {
        if self.register.text.is_empty() {
            return;
        }
        let count = count.min((MAX_PASTE_BYTES / self.register.text.len()).max(1));
        let block = self.register.text.repeat(count);
        let s = buf.text.as_str();
        let p = buf.cursor;
        if self.register.linewise {
            let at = if before {
                line_start(s, p)
            } else {
                let le = line_end(s, p);
                if le < s.len() {
                    le + 1
                } else {
                    // Last line without a trailing newline.
                    let inserted = format!("\n{}", &block[..block.len() - 1]);
                    buf.replace(le..le, &inserted);
                    buf.cursor = first_non_blank(buf.text, le + 1);
                    return;
                }
            };
            buf.replace(at..at, &block);
            buf.cursor = first_non_blank(buf.text, at);
        } else {
            let at = if before || p >= line_end(s, p) {
                p
            } else {
                next(s, p)
            };
            buf.replace(at..at, &block);
            buf.cursor = prev(buf.text, at + block.len());
        }
    }

    fn motion(
        &mut self,
        buf: &Buffer,
        motion: Motion,
        count: Option<usize>,
        operator: bool,
    ) -> Option<(usize, Kind)> {
        let s = buf.text.as_str();
        let p = buf.cursor;
        let n = count.unwrap_or(1);
        let len = s.len();
        Some(match motion {
            Motion::Left => {
                let ls = line_start(s, p);
                let mut t = p;
                for _ in 0..n {
                    if t <= ls {
                        break;
                    }
                    t = prev(s, t);
                }
                (t, Kind::Exclusive)
            }
            Motion::Right => {
                let limit = if operator {
                    line_end(s, p)
                } else {
                    last_char(s, p)
                };
                let mut t = p;
                for _ in 0..n {
                    if t >= limit {
                        break;
                    }
                    t = next(s, t);
                }
                (t, Kind::Exclusive)
            }
            Motion::Up | Motion::Down => {
                let column = *self.column.get_or_insert_with(|| column(s, p));
                let start = line_start(s, p);
                let target = if motion == Motion::Down {
                    lines_down(s, start, n)
                } else {
                    lines_up(s, start, n)
                };
                if target == start {
                    return None;
                }
                (at_column(s, target, column), Kind::Linewise)
            }
            Motion::LineStart => (line_start(s, p), Kind::Exclusive),
            Motion::FirstNonBlank => (first_non_blank(s, p), Kind::Exclusive),
            Motion::LineEnd => {
                let line = lines_down(s, line_start(s, p), n - 1);
                if operator {
                    (line_end(s, line), Kind::Exclusive)
                } else {
                    (last_char(s, line), Kind::Inclusive)
                }
            }
            Motion::NextLine | Motion::PrevLine => {
                let start = line_start(s, p);
                let target = if motion == Motion::NextLine {
                    lines_down(s, start, n)
                } else {
                    lines_up(s, start, n)
                };
                if target == start {
                    return None;
                }
                (first_non_blank(s, target), Kind::Linewise)
            }
            Motion::WordStart { big } => {
                let mut t = p;
                for _ in 0..n {
                    t = word_start(s, t, big);
                }
                (t, Kind::Exclusive)
            }
            Motion::WordBack { big } => {
                let mut t = p;
                for _ in 0..n {
                    t = word_back(s, t, big);
                }
                (t, Kind::Exclusive)
            }
            Motion::WordEnd { big } => {
                let mut t = p;
                for _ in 0..n {
                    t = word_end(s, t, big);
                }
                (t, Kind::Inclusive)
            }
            Motion::FileStart | Motion::FileEnd => {
                let line = match (motion, count) {
                    (_, Some(line)) => line - 1,
                    (Motion::FileStart, None) => 0,
                    _ => usize::MAX,
                };
                (first_non_blank(s, lines_down(s, 0, line)), Kind::Linewise)
            }
            Motion::ParagraphNext => {
                let mut t = line_start(s, p);
                for _ in 0..n {
                    t = paragraph(s, t, true);
                }
                (t.min(len), Kind::Exclusive)
            }
            Motion::ParagraphBack => {
                let mut t = line_start(s, p);
                for _ in 0..n {
                    t = paragraph(s, t, false);
                }
                (t, Kind::Exclusive)
            }
            Motion::MatchPair => (match_pair(s, p)?, Kind::Inclusive),
            Motion::Find {
                target,
                forward,
                till,
            } => {
                self.last_find = Some((target, forward, till));
                find_in_line(s, p, target, forward, till, n, false)?
            }
            Motion::RepeatFind { reverse } => {
                let (target, forward, till) = self.last_find?;
                find_in_line(s, p, target, forward != reverse, till, n, true)?
            }
        })
    }

    /// Feed this frame's input to the engine. Call only while the editor has
    /// focus, before `TextEdit::show`. Consumed events are removed.
    pub fn drive(&mut self, ctx: &egui::Context, id: egui::Id, text: &mut String) -> Outcome {
        let mut out = Outcome::default();
        let mut events = ctx.input_mut(|i| std::mem::take(&mut i.events));
        if !self.deferred.is_empty() {
            let mut deferred = std::mem::take(&mut self.deferred);
            deferred.append(&mut events);
            events = deferred;
        }
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        let selection = state
            .cursor
            .char_range()
            .map(|r| (r.secondary.index, r.primary.index));
        let reconcile = self.mode != Mode::Insert && selection.is_some() && selection != self.shown;
        if !reconcile {
            self.collapse_selection = self.collapse_selection.saturating_sub(1);
        }
        if !reconcile && !events.iter().any(|event| self.wants(event)) {
            ctx.input_mut(|i| i.events = events);
            return out;
        }
        let (secondary, primary) = selection.unwrap_or((0, 0));
        let mut undoer = state.undoer();
        let mut history = Undo(&mut undoer);
        let primary_byte = byte_index(text, primary);
        let mut buf = Buffer::new(text, primary_byte, &mut history);
        if reconcile {
            let (anchor, cursor) = self.reconcile_external(buf.text, secondary, primary);
            buf.anchor = anchor;
            buf.cursor = cursor;
        } else if self.mode.visual() {
            buf.anchor = byte_index(buf.text, self.visual.0);
            buf.cursor = byte_index(buf.text, self.visual.1);
        }
        let mut keep = Vec::with_capacity(events.len());
        let mut typed = false;
        let mut events = events.into_iter();
        while let Some(event) = events.next() {
            if self.mode == Mode::Insert {
                if is_escape(&event) {
                    if typed {
                        // Let TextEdit apply earlier typing before normal-mode keys.
                        self.deferred.push(event);
                        self.deferred.extend(events.by_ref());
                        ctx.request_repaint();
                        break;
                    }
                    self.key(&mut buf, Key::Escape);
                } else {
                    typed |= matches!(
                        event,
                        egui::Event::Text(_)
                            | egui::Event::Paste(_)
                            | egui::Event::Ime(_)
                            | egui::Event::Key { pressed: true, .. }
                    );
                    keep.push(event);
                }
                continue;
            }
            match event {
                egui::Event::Text(ref t) => {
                    for (index, c) in t.char_indices() {
                        if self.mode == Mode::Insert {
                            keep.push(egui::Event::Text(t[index..].to_owned()));
                            typed = true;
                            break;
                        }
                        self.key(&mut buf, Key::Char(c));
                    }
                }
                egui::Event::Ime(_) => {}
                egui::Event::Key {
                    key,
                    pressed,
                    modifiers,
                    ..
                } => match normal_key(key, modifiers) {
                    Mapping::Pass => keep.push(event),
                    Mapping::Drop => {}
                    Mapping::Key(mapped) => {
                        if pressed {
                            self.key(&mut buf, mapped);
                        }
                    }
                },
                _ => keep.push(event),
            }
        }
        out.changed = buf.changed;
        out.search = buf.search;
        let (cursor, anchor) = (buf.cursor, buf.anchor);
        let cursor_char = char_index(text, cursor);
        if out.changed {
            undoer.add_undo(&(
                egui::text::CCursorRange::one(egui::text::CCursor::new(cursor_char)),
                text.clone(),
            ));
        }
        state.set_undoer(undoer);
        let range = self.shown_range(text, anchor, cursor);
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(range.0),
                egui::text::CCursor::new(range.1),
            )));
        state.store(ctx, id);
        self.shown = (self.mode != Mode::Insert).then_some(range);
        ctx.input_mut(|i| i.events = keep);
        out
    }

    /// Reconcile Vim mode and selection when `TextEdit` changed the cursor or
    /// text directly (such as `Command+V`, `Command+Z`, or pointer selection)
    /// so the mode badge and block cursor update on the same frame.
    pub fn sync(
        &mut self,
        ctx: &egui::Context,
        id: egui::Id,
        output: &mut egui::text_edit::TextEditOutput,
        text: &str,
    ) {
        if self.mode == Mode::Insert {
            return;
        }
        let selection = output
            .cursor_range
            .map(|r| (r.secondary.index, r.primary.index));
        let Some((secondary, primary)) = selection else {
            return;
        };
        if selection == self.shown && !output.response.changed() {
            return;
        }
        let (anchor, cursor) = self.reconcile_external(text, secondary, primary);
        let range = self.shown_range(text, anchor, cursor);
        let ccursor = egui::text::CCursorRange::two(
            egui::text::CCursor::new(range.0),
            egui::text::CCursor::new(range.1),
        );
        if output.cursor_range != Some(ccursor) {
            output.cursor_range = Some(ccursor);
            output.state.cursor.set_char_range(Some(ccursor));
            output.state.clone().store(ctx, id);
        }
        self.shown = Some(range);
    }

    fn reconcile_external(
        &mut self,
        text: &str,
        secondary: usize,
        primary: usize,
    ) -> (usize, usize) {
        self.pending.clear();
        let secondary_byte = byte_index(text, secondary);
        let primary_byte = byte_index(text, primary);
        if self.collapse_selection > 0 {
            self.collapse_selection = 0;
            self.mode = Mode::Normal;
            let cursor = clamp(text, secondary_byte.min(primary_byte));
            (cursor, cursor)
        } else if primary != secondary {
            self.mode = Mode::Visual;
            let cursor = if primary_byte > secondary_byte {
                prev(text, primary_byte)
            } else {
                primary_byte
            };
            (secondary_byte, cursor)
        } else {
            if self.mode.visual() {
                self.mode = Mode::Normal;
            }
            let cursor = clamp(text, primary_byte);
            (cursor, cursor)
        }
    }

    fn shown_range(&mut self, text: &str, anchor: usize, cursor: usize) -> (usize, usize) {
        let cursor_char = char_index(text, cursor);
        if self.mode.visual() {
            let anchor_char = char_index(text, anchor);
            self.visual = (anchor_char, cursor_char);
            let (a, b) = sorted(anchor, cursor);
            let (start, end) = if self.mode == Mode::VisualLine {
                (line_start(text, a), line_end(text, b))
            } else {
                (a, next(text, b))
            };
            let (start, end) = (char_index(text, start), char_index(text, end));
            if cursor >= anchor {
                (start, end)
            } else {
                (end, start)
            }
        } else {
            (cursor_char, cursor_char)
        }
    }

    fn wants(&self, event: &egui::Event) -> bool {
        if self.mode == Mode::Insert {
            return is_escape(event);
        }
        match event {
            egui::Event::Text(_) | egui::Event::Ime(_) => true,
            egui::Event::Key { key, modifiers, .. } => {
                !matches!(normal_key(*key, *modifiers), Mapping::Pass)
            }
            _ => false,
        }
    }
}

#[derive(Default)]
pub struct Outcome {
    pub changed: bool,
    pub search: Option<Search>,
}

enum Mapping {
    Pass,
    Drop,
    Key(Key),
}

fn normal_key(key: egui::Key, modifiers: egui::Modifiers) -> Mapping {
    use egui::Key as K;
    if key == K::A && modifiers.command && !modifiers.shift && !modifiers.alt {
        return Mapping::Key(Key::SelectAll);
    }
    if modifiers.alt || modifiers.mac_cmd || (modifiers.command && !modifiers.ctrl) {
        return Mapping::Pass;
    }
    if modifiers.ctrl {
        return match key {
            K::R => Mapping::Key(Key::Redo),
            K::OpenBracket => Mapping::Key(Key::Escape),
            _ => Mapping::Pass,
        };
    }
    Mapping::Key(match key {
        K::Escape => Key::Escape,
        K::Enter => Key::Enter,
        K::Backspace => Key::Backspace,
        K::Delete => Key::Delete,
        K::ArrowLeft => Key::Left,
        K::ArrowRight => Key::Right,
        K::ArrowUp => Key::Up,
        K::ArrowDown => Key::Down,
        K::Home | K::End | K::PageUp | K::PageDown => return Mapping::Pass,
        // Printable keys arrive as Text events; Tab has no normal-mode meaning.
        _ => return Mapping::Drop,
    })
}

fn is_escape(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key { key: egui::Key::Escape, pressed: true, modifiers, .. }
            if !modifiers.alt && !modifiers.mac_cmd && !modifiers.ctrl && !modifiers.command
    ) || matches!(
        event,
        egui::Event::Key { key: egui::Key::OpenBracket, pressed: true, modifiers, .. }
            if modifiers.ctrl && !modifiers.alt && !modifiers.mac_cmd
    )
}

struct Undo<'a>(&'a mut egui::text_edit::TextEditUndoer);

impl History for Undo<'_> {
    fn checkpoint(&mut self, text: &str, cursor: usize) {
        let cursor = egui::text::CCursor::new(char_index(text, cursor));
        self.0
            .add_undo(&(egui::text::CCursorRange::one(cursor), text.to_owned()));
    }
    fn restore(&mut self, text: &mut String, cursor: &mut usize, redo: bool) -> bool {
        let current = (
            egui::text::CCursorRange::one(egui::text::CCursor::new(char_index(text, *cursor))),
            text.clone(),
        );
        let restored = if redo {
            self.0.redo(&current)
        } else {
            self.0.undo(&current)
        };
        let Some((range, restored)) = restored.cloned() else {
            return false;
        };
        *text = restored;
        *cursor = byte_index(text, range.as_sorted_char_range().start);
        true
    }
}

/// Paint the normal-mode block cursor over the character at the caret. Like
/// terminal Vim, the block is hollow while the window itself is inactive.
pub fn paint_cursor(ui: &egui::Ui, output: &egui::text_edit::TextEditOutput) {
    if !ui.memory(|m| m.has_focus(output.response.id)) {
        return;
    }
    let active = output.response.has_focus();
    let Some(range) = output.cursor_range else {
        return;
    };
    let offset = output.galley_pos.to_vec2();
    let at = output
        .galley
        .pos_from_cursor(range.primary)
        .translate(offset);
    let following = output
        .galley
        .pos_from_cursor(egui::text::CCursor::new(range.primary.index + 1))
        .translate(offset);
    let width = if (following.top() - at.top()).abs() < 0.5 && following.left() > at.left() {
        following.left() - at.left()
    } else {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        ui.fonts_mut(|fonts| fonts.glyph_width(&font, ' '))
    };
    let rect = egui::Rect::from_min_size(at.min, egui::vec2(width, at.height()));
    let color = ui.visuals().text_color();
    if active {
        ui.painter()
            .rect_filled(rect, 1.0, color.linear_multiply(0.4));
    } else {
        ui.painter().rect_stroke(
            rect,
            1.0,
            egui::Stroke::new(1.0_f32, color.linear_multiply(0.6)),
            egui::StrokeKind::Inside,
        );
    }
}

fn parse(keys: &[Key], visual: bool) -> Step<(Option<usize>, Cmd)> {
    let (count, used) = read_count(keys);
    let rest = &keys[used..];
    let Some(&first) = rest.first() else {
        return Step::Incomplete;
    };
    let done = |cmd| Step::Done((count, cmd));
    let Key::Char(c) = first else {
        return match first {
            Key::Escape if visual => done(Cmd::ExitVisual),
            Key::Redo if !visual => done(Cmd::Redo),
            Key::Delete if visual => done(Cmd::VisualOp(Op::Delete)),
            Key::Delete => done(Cmd::Operate(Op::Delete, Target::Motion(Motion::Right))),
            Key::Escape | Key::Redo => Step::Invalid,
            _ => motion_cmd(rest, count),
        };
    };
    if visual {
        let op = match c {
            'd' | 'x' | 'X' | 'D' => Some(Op::Delete),
            'y' | 'Y' => Some(Op::Yank),
            'c' | 's' | 'C' | 'S' => Some(Op::Change),
            '>' => Some(Op::Indent),
            '<' => Some(Op::Outdent),
            '~' => Some(Op::ToggleCase),
            'u' => Some(Op::Lower),
            'U' => Some(Op::Upper),
            _ => None,
        };
        if let Some(op) = op {
            return done(Cmd::VisualOp(op));
        }
        return match c {
            'v' => done(Cmd::Visual(Mode::Visual)),
            'V' => done(Cmd::Visual(Mode::VisualLine)),
            'o' | 'O' => done(Cmd::VisualSwap),
            'J' => done(Cmd::VisualJoin),
            '/' | '?' => done(Cmd::Search(Search::Open)),
            'i' | 'a' => match object(rest) {
                Step::Incomplete => Step::Incomplete,
                Step::Invalid => Step::Invalid,
                Step::Done((object, around)) => done(Cmd::VisualObject(object, around)),
            },
            _ => motion_cmd(rest, count),
        };
    }
    let operator = match c {
        'd' => Some(Op::Delete),
        'c' => Some(Op::Change),
        'y' => Some(Op::Yank),
        '>' => Some(Op::Indent),
        '<' => Some(Op::Outdent),
        _ => None,
    };
    if let Some(op) = operator {
        let after = &rest[1..];
        let (inner, used) = read_count(after);
        let count = match (count, inner) {
            (Some(a), Some(b)) => Some(a.saturating_mul(b).min(MAX_COUNT)),
            (a, b) => a.or(b),
        };
        let after = &after[used..];
        let operate = |target| Step::Done((count, Cmd::Operate(op, target)));
        return match after.first() {
            None => Step::Incomplete,
            Some(Key::Char(d)) if *d == c => operate(Target::Lines),
            Some(Key::Char('i' | 'a')) => match object(after) {
                Step::Incomplete => Step::Incomplete,
                Step::Invalid => Step::Invalid,
                Step::Done((object, around)) => operate(Target::Object(object, around)),
            },
            Some(_) => match motion(after) {
                Step::Incomplete => Step::Incomplete,
                Step::Invalid => Step::Invalid,
                Step::Done(motion) => operate(Target::Motion(motion)),
            },
        };
    }
    let motion_target = |m| Cmd::Operate(Op::Delete, Target::Motion(m));
    match c {
        'x' => done(motion_target(Motion::Right)),
        'X' => done(motion_target(Motion::Left)),
        'D' => done(motion_target(Motion::LineEnd)),
        's' => done(Cmd::Operate(Op::Change, Target::Motion(Motion::Right))),
        'S' => done(Cmd::Operate(Op::Change, Target::Lines)),
        'C' => done(Cmd::Operate(Op::Change, Target::Motion(Motion::LineEnd))),
        'Y' => done(Cmd::Operate(Op::Yank, Target::Lines)),
        'p' => done(Cmd::Paste { before: false }),
        'P' => done(Cmd::Paste { before: true }),
        'J' => done(Cmd::Join),
        '~' => done(Cmd::ToggleChar),
        'u' => done(Cmd::Undo),
        '.' => done(Cmd::Repeat),
        'i' => done(Cmd::Insert(InsertAt::Before)),
        'a' => done(Cmd::Insert(InsertAt::After)),
        'I' => done(Cmd::Insert(InsertAt::LineStart)),
        'A' => done(Cmd::Insert(InsertAt::LineEnd)),
        'o' => done(Cmd::Insert(InsertAt::Below)),
        'O' => done(Cmd::Insert(InsertAt::Above)),
        'v' => done(Cmd::Visual(Mode::Visual)),
        'V' => done(Cmd::Visual(Mode::VisualLine)),
        '/' | '?' => done(Cmd::Search(Search::Open)),
        'n' => done(Cmd::Search(Search::Next)),
        'N' => done(Cmd::Search(Search::Previous)),
        'r' => match rest.get(1) {
            None => Step::Incomplete,
            Some(Key::Char(with)) => done(Cmd::Replace(*with)),
            Some(_) => Step::Invalid,
        },
        _ => motion_cmd(rest, count),
    }
}

fn motion_cmd(keys: &[Key], count: Option<usize>) -> Step<(Option<usize>, Cmd)> {
    match motion(keys) {
        Step::Incomplete => Step::Incomplete,
        Step::Invalid => Step::Invalid,
        Step::Done(motion) => Step::Done((count, Cmd::Move(motion))),
    }
}

fn read_count(keys: &[Key]) -> (Option<usize>, usize) {
    let mut count: Option<usize> = None;
    let mut used = 0;
    while let Some(Key::Char(c)) = keys.get(used) {
        let Some(digit) = c.to_digit(10) else { break };
        if digit == 0 && count.is_none() {
            break;
        }
        count = Some((count.unwrap_or(0) * 10 + digit as usize).min(MAX_COUNT));
        used += 1;
    }
    (count, used)
}

fn motion(keys: &[Key]) -> Step<Motion> {
    let Some(&first) = keys.first() else {
        return Step::Incomplete;
    };
    Step::Done(match first {
        Key::Left | Key::Backspace | Key::Char('h') => Motion::Left,
        Key::Right | Key::Char('l' | ' ') => Motion::Right,
        Key::Down | Key::Char('j') => Motion::Down,
        Key::Up | Key::Char('k') => Motion::Up,
        Key::Enter | Key::Char('+') => Motion::NextLine,
        Key::Char('-') => Motion::PrevLine,
        Key::Char('0') => Motion::LineStart,
        Key::Char('^') => Motion::FirstNonBlank,
        Key::Char('$') => Motion::LineEnd,
        Key::Char('w') => Motion::WordStart { big: false },
        Key::Char('W') => Motion::WordStart { big: true },
        Key::Char('b') => Motion::WordBack { big: false },
        Key::Char('B') => Motion::WordBack { big: true },
        Key::Char('e') => Motion::WordEnd { big: false },
        Key::Char('E') => Motion::WordEnd { big: true },
        Key::Char('G') => Motion::FileEnd,
        Key::Char('}') => Motion::ParagraphNext,
        Key::Char('{') => Motion::ParagraphBack,
        Key::Char('%') => Motion::MatchPair,
        Key::Char(';') => Motion::RepeatFind { reverse: false },
        Key::Char(',') => Motion::RepeatFind { reverse: true },
        Key::Char(c @ ('f' | 'F' | 't' | 'T')) => {
            return match keys.get(1) {
                None => Step::Incomplete,
                Some(Key::Char(target)) => Step::Done(Motion::Find {
                    target: *target,
                    forward: c.is_lowercase(),
                    till: matches!(c, 't' | 'T'),
                }),
                Some(_) => Step::Invalid,
            };
        }
        Key::Char('g') => {
            return match keys.get(1) {
                None => Step::Incomplete,
                Some(Key::Char('g')) => Step::Done(Motion::FileStart),
                Some(_) => Step::Invalid,
            };
        }
        _ => return Step::Invalid,
    })
}

fn object(keys: &[Key]) -> Step<(Object, bool)> {
    let around = keys.first() == Some(&Key::Char('a'));
    let Some(second) = keys.get(1) else {
        return Step::Incomplete;
    };
    let Key::Char(c) = second else {
        return Step::Invalid;
    };
    let object = match c {
        'w' => Object::Word { big: false },
        'W' => Object::Word { big: true },
        '"' | '\'' | '`' => Object::Quote(*c),
        '(' | ')' | 'b' => Object::Pair('(', ')'),
        '[' | ']' => Object::Pair('[', ']'),
        '{' | '}' | 'B' => Object::Pair('{', '}'),
        _ => return Step::Invalid,
    };
    Step::Done((object, around))
}

// Text helpers. All positions are byte offsets on char boundaries.

fn ch(s: &str, p: usize) -> Option<char> {
    s.get(p..)?.chars().next()
}
fn next(s: &str, p: usize) -> usize {
    p + ch(s, p).map_or(0, char::len_utf8)
}
fn prev(s: &str, p: usize) -> usize {
    s[..p].chars().next_back().map_or(p, |c| p - c.len_utf8())
}
fn advance(s: &str, p: usize, n: usize) -> usize {
    (0..n).fold(p, |q, _| next(s, q))
}
fn sorted(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}
fn floor_boundary(s: &str, mut p: usize) -> usize {
    p = p.min(s.len());
    while !s.is_char_boundary(p) {
        p -= 1;
    }
    p
}
fn line_start(s: &str, p: usize) -> usize {
    s[..p].rfind('\n').map_or(0, |i| i + 1)
}
fn line_end(s: &str, p: usize) -> usize {
    s[p..].find('\n').map_or(s.len(), |i| p + i)
}
fn last_char(s: &str, p: usize) -> usize {
    let (ls, le) = (line_start(s, p), line_end(s, p));
    if le > ls { prev(s, le) } else { ls }
}
fn clamp(s: &str, p: usize) -> usize {
    let p = floor_boundary(s, p);
    p.min(last_char(s, p))
}
fn first_non_blank(s: &str, p: usize) -> usize {
    let ls = line_start(s, p);
    let le = line_end(s, p);
    s[ls..le]
        .find(|c: char| c != ' ' && c != '\t')
        .map_or(le, |i| ls + i)
}
fn indentation(s: &str, p: usize) -> &str {
    let ls = line_start(s, p);
    let le = line_end(s, p);
    let line = &s[ls..le];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}
fn column(s: &str, p: usize) -> usize {
    s[line_start(s, p)..p].chars().count()
}
fn at_column(s: &str, line: usize, column: usize) -> usize {
    let le = line_end(s, line);
    s[line..le]
        .char_indices()
        .nth(column)
        .map_or_else(|| last_char(s, line), |(i, _)| line + i)
}
fn lines_down(s: &str, mut start: usize, n: usize) -> usize {
    for _ in 0..n {
        let le = line_end(s, start);
        if le >= s.len() {
            break;
        }
        start = le + 1;
    }
    start
}
fn lines_up(s: &str, mut start: usize, n: usize) -> usize {
    for _ in 0..n {
        if start == 0 {
            break;
        }
        start = line_start(s, start - 1);
    }
    start
}
fn byte_index(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map_or(s.len(), |(i, _)| i)
}
fn char_index(s: &str, byte: usize) -> usize {
    s[..floor_boundary(s, byte)].chars().count()
}
fn toggle_case(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            let mapped: Vec<char> = if c.is_uppercase() {
                c.to_lowercase().collect()
            } else {
                c.to_uppercase().collect()
            };
            mapped
        })
        .collect()
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Class {
    Newline,
    Space,
    Word,
    Punct,
}
fn class(c: char, big: bool) -> Class {
    if c == '\n' {
        Class::Newline
    } else if c.is_whitespace() {
        Class::Space
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}
fn class_at(s: &str, p: usize, big: bool) -> Option<Class> {
    ch(s, p).map(|c| class(c, big))
}
fn empty_line_at(s: &str, p: usize) -> bool {
    ch(s, p) == Some('\n') && (p == 0 || s.as_bytes()[p - 1] == b'\n')
}
/// Last position of the run of same-class characters containing `p`.
fn run_end(s: &str, p: usize, big: bool) -> usize {
    let class = class_at(s, p, big);
    let mut q = p;
    while next(s, q) < s.len() && class_at(s, next(s, q), big) == class {
        q = next(s, q);
    }
    q
}
fn word_start(s: &str, p: usize, big: bool) -> usize {
    let len = s.len();
    let mut q = p;
    if let Some(k @ (Class::Word | Class::Punct)) = class_at(s, q, big) {
        while q < len && class_at(s, q, big) == Some(k) {
            q = next(s, q);
        }
    }
    while q < len {
        match class_at(s, q, big) {
            Some(Class::Newline) => {
                q += 1;
                if empty_line_at(s, q) {
                    return q;
                }
            }
            Some(Class::Space) => q = next(s, q),
            _ => break,
        }
    }
    q
}
fn word_end(s: &str, p: usize, big: bool) -> usize {
    let len = s.len();
    let mut q = next(s, p);
    while q < len && matches!(class_at(s, q, big), Some(Class::Newline | Class::Space)) {
        q = next(s, q);
    }
    if q >= len {
        return prev(s, len).max(p);
    }
    run_end(s, q, big)
}
fn word_back(s: &str, p: usize, big: bool) -> usize {
    if p == 0 {
        return 0;
    }
    let mut q = prev(s, p);
    while q > 0 {
        match class_at(s, q, big) {
            Some(Class::Newline) if empty_line_at(s, q) => return q,
            Some(Class::Newline | Class::Space) => q = prev(s, q),
            _ => break,
        }
    }
    let class = class_at(s, q, big);
    while q > 0 && class_at(s, prev(s, q), big) == class {
        q = prev(s, q);
    }
    q
}
fn paragraph(s: &str, start: usize, forward: bool) -> usize {
    let blank = |line: usize| line_end(s, line) == line;
    let step = |line: usize| {
        if forward {
            lines_down(s, line, 1)
        } else {
            lines_up(s, line, 1)
        }
    };
    let end = if forward { s.len() } else { 0 };
    let mut line = start;
    // Blank lines at the start belong to no paragraph; skip them first.
    while blank(line) {
        let moved = step(line);
        if moved == line {
            return end;
        }
        line = moved;
    }
    loop {
        let moved = step(line);
        if moved == line {
            return end;
        }
        line = moved;
        if blank(line) {
            return line;
        }
    }
}
fn match_pair(s: &str, p: usize) -> Option<usize> {
    let le = line_end(s, p);
    let (at, c) = s[p..le]
        .char_indices()
        .find(|(_, c)| "()[]{}".contains(*c))
        .map(|(i, c)| (p + i, c))?;
    let (open, close, forward) = match c {
        '(' => ('(', ')', true),
        '[' => ('[', ']', true),
        '{' => ('{', '}', true),
        ')' => ('(', ')', false),
        ']' => ('[', ']', false),
        _ => ('{', '}', false),
    };
    if forward {
        matching_close(s, next(s, at), open, close)
    } else {
        matching_open(s, at, open, close)
    }
}
/// Position of the `close` balancing an `open` that precedes `from`.
fn matching_close(s: &str, from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s[from..].char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            if depth == 0 {
                return Some(from + i);
            }
            depth -= 1;
        }
    }
    None
}
/// Position of the `open` balancing a `close` at or after `before`.
fn matching_open(s: &str, before: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s[..before].char_indices().rev() {
        if c == close {
            depth += 1;
        } else if c == open {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}
fn find_in_line(
    s: &str,
    p: usize,
    target: char,
    forward: bool,
    till: bool,
    n: usize,
    repeat: bool,
) -> Option<(usize, Kind)> {
    let (ls, le) = (line_start(s, p), line_end(s, p));
    let mut q = p;
    for i in 0..n {
        // Repeating `t` from just before a match must skip that match.
        let skip = repeat && till && i == 0;
        q = if forward {
            let from = if skip {
                next(s, next(s, q))
            } else {
                next(s, q)
            };
            if from > le {
                return None;
            }
            from + s[from..le].find(target)?
        } else {
            let to = if skip { prev(s, q).max(ls) } else { q };
            ls + s[ls..to].rfind(target)?
        };
    }
    Some(if forward {
        (if till { prev(s, q) } else { q }, Kind::Inclusive)
    } else {
        (if till { next(s, q) } else { q }, Kind::Exclusive)
    })
}
fn object_range(s: &str, p: usize, object: Object, around: bool) -> Option<Range<usize>> {
    match object {
        Object::Word { big } => {
            let class = class_at(s, p, big)?;
            if class == Class::Newline {
                return None;
            }
            let mut start = p;
            while start > 0 && class_at(s, prev(s, start), big) == Some(class) {
                start = prev(s, start);
            }
            let mut end = next(s, run_end(s, p, big));
            if around {
                let space = |q: usize| class_at(s, q, big) == Some(Class::Space);
                if class == Class::Space {
                    if end < s.len() && !matches!(class_at(s, end, big), Some(Class::Newline)) {
                        end = next(s, run_end(s, end, big));
                    }
                } else if space(end) {
                    end = next(s, run_end(s, end, big));
                } else {
                    let ls = line_start(s, p);
                    while start > ls && space(prev(s, start)) {
                        start = prev(s, start);
                    }
                }
            }
            Some(start..end)
        }
        Object::Quote(quote) => {
            let (ls, le) = (line_start(s, p), line_end(s, p));
            let quotes: Vec<usize> = s[ls..le]
                .match_indices(quote)
                .map(|(i, _)| ls + i)
                .collect();
            let (open, close) = quotes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[open, close]| (open, close))
                .find(|(_, close)| *close >= p)?;
            Some(if around {
                open..close + quote.len_utf8()
            } else {
                open + quote.len_utf8()..close
            })
        }
        Object::Pair(open, close) => {
            let start = match ch(s, p) {
                Some(c) if c == open => p,
                Some(c) if c == close => matching_open(s, p, open, close)?,
                _ => matching_open(s, p, open, close)?,
            };
            let end = matching_close(s, next(s, start), open, close)?;
            Some(if around {
                start..next(s, end)
            } else {
                next(s, start)..end
            })
        }
    }
}

fn join(buf: &mut Buffer, joins: usize) {
    for _ in 0..joins {
        let s = buf.text.as_str();
        let le = line_end(s, buf.cursor);
        if le >= s.len() {
            break;
        }
        let mut q = le + 1;
        while matches!(ch(s, q), Some(' ' | '\t')) {
            q += 1;
        }
        let blank_before = le == line_start(s, le) || s[..le].ends_with([' ', '\t']);
        let separator = if blank_before || matches!(ch(s, q), None | Some('\n' | ')')) {
            ""
        } else {
            " "
        };
        buf.replace(le..q, separator);
        buf.cursor = le;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Stack {
        undo: Vec<(String, usize)>,
        redo: Vec<(String, usize)>,
    }
    impl History for Stack {
        fn checkpoint(&mut self, text: &str, cursor: usize) {
            self.undo.push((text.to_owned(), cursor));
            self.redo.clear();
        }
        fn restore(&mut self, text: &mut String, cursor: &mut usize, redo: bool) -> bool {
            let (from, to) = if redo {
                (&mut self.redo, &mut self.undo)
            } else {
                (&mut self.undo, &mut self.redo)
            };
            let Some((t, c)) = from.pop() else {
                return false;
            };
            to.push((std::mem::replace(text, t), *cursor));
            *cursor = c;
            true
        }
    }

    struct Session {
        vim: Vim,
        text: String,
        cursor: usize,
        anchor: usize,
        history: Stack,
    }

    /// `|` in the input marks the cursor.
    fn session(marked: &str) -> Session {
        let cursor = marked.find('|').expect("cursor marker");
        Session {
            vim: Vim::default(),
            text: marked.replacen('|', "", 1),
            cursor,
            anchor: cursor,
            history: Stack::default(),
        }
    }

    impl Session {
        fn keys(&mut self, keys: &str) -> &mut Self {
            let mut buf = Buffer::new(&mut self.text, self.cursor, &mut self.history);
            buf.anchor = self.anchor;
            for c in keys.chars() {
                let key = match c {
                    '⎋' => Key::Escape,
                    '⏎' => Key::Enter,
                    '®' => Key::Redo,
                    c if self.vim.mode == Mode::Insert => {
                        let at = buf.cursor;
                        buf.replace(at..at, c.encode_utf8(&mut [0; 4]));
                        buf.cursor = at + c.len_utf8();
                        continue;
                    }
                    c => Key::Char(c),
                };
                self.vim.key(&mut buf, key);
            }
            self.cursor = buf.cursor;
            self.anchor = buf.anchor;
            self
        }
        fn marked(&self) -> String {
            let mut text = self.text.clone();
            text.insert(self.cursor, '|');
            text
        }
        fn register(&self) -> &str {
            &self.vim.register.text
        }
    }

    fn check(start: &str, keys: &str, expected: &str) {
        let mut s = session(start);
        s.keys(keys);
        assert_eq!(s.marked(), expected, "{start:?} + {keys:?}");
    }

    #[test]
    fn character_and_line_motions() {
        check("SEL|ECT 1", "h", "SE|LECT 1");
        check("SEL|ECT 1", "3l", "SELECT| 1");
        check("SEL|ECT 1", "$", "SELECT |1");
        check("SEL|ECT 1", "99l", "SELECT |1");
        check("  SEL|ECT", "0", "|  SELECT");
        check("  SEL|ECT", "^", "  |SELECT");
        check("a|b\ncd\nef", "2j", "ab\ncd\ne|f");
        check("abcdef\nx\nabc|def", "kk", "abc|def\nx\nabcdef");
        check("|a\nb\nc", "G", "a\nb\n|c");
        check("a\nb\n|c", "gg", "|a\nb\nc");
        check("a\nb\n|c", "2G", "a\n|b\nc");
        check("a|bc\n  def", "⏎", "abc\n  |def");
    }

    #[test]
    fn vertical_motion_keeps_its_column() {
        check("abcdef|g\nx\nabcdefgh", "jj", "abcdefg\nx\nabcdef|gh");
        check("abc|d\n\nxyz", "$jj", "abcd\n\nxy|z");
    }

    #[test]
    fn word_motions() {
        check("|select a.b from t", "w", "select |a.b from t");
        check("|select a.b from t", "2w", "select a|.b from t");
        check("|select a.b from t", "2W", "select a.b |from t");
        check("select a.b |from t", "b", "select a.|b from t");
        check("select a.b |from t", "B", "select |a.b from t");
        check("|select a.b", "e", "selec|t a.b");
        check("selec|t a.b", "e", "select |a.b");
        check("|ab\n\ncd", "w", "ab\n|\ncd");
        check("ab\n\n|cd", "b", "ab\n|\ncd");
    }

    #[test]
    fn find_and_repeat() {
        check("|select a, b, c", "f,", "select a|, b, c");
        check("|select a, b, c", "f,;", "select a, b|, c");
        check("|select a, b, c", "t,;", "select a, |b, c");
        check("select a, b, |c", "F,", "select a, b|, c");
        check("select a, b, |c", "F,,", "select a, b|, c");
        check("select a, |b, c", "f,,", "select a|, b, c");
        check("|abc", "fz", "|abc");
    }

    #[test]
    fn paragraphs_and_pairs() {
        check("|a\nb\n\nc\n\nd", "}", "a\nb\n|\nc\n\nd");
        check("|a\nb\n\nc\n\nd", "2}", "a\nb\n\nc\n|\nd");
        check("a\n\nc|", "{", "a\n|\nc");
        check("count|(f(x))", "%", "count(f(x)|)");
        check("count(f(x)|)", "%", "count|(f(x))");
    }

    #[test]
    fn deleting() {
        check("SEL|ECT", "x", "SEL|CT");
        check("SEL|ECT", "3x", "SE|L");
        check("SEL|ECT", "X", "SE|ECT");
        check("SELECT |a FROM t", "dw", "SELECT |FROM t");
        check("SELECT |a FROM t", "d2w", "SELECT |t");
        check("SELECT |a FROM t", "2dw", "SELECT |t");
        check("SELECT |a FROM t", "D", "SELECT| ");
        check("SELECT |a FROM t", "d$", "SELECT| ");
        check("SELECT |a FROM t", "d0", "|a FROM t");
        check("SELECT a |FROM t", "db", "SELECT |FROM t");
        check("SELECT a |FROM t", "de", "SELECT a | t");
        check("a(b, |c)", "dt)", "a(b, |)");
        check("a(b, |c)", "df)", "a(b,| ");
        check("ab |cd\nef", "dw", "ab| \nef");
    }

    #[test]
    fn linewise_delete_and_paste() {
        let mut s = session("one\nt|wo\nthree");
        s.keys("dd");
        assert_eq!(s.marked(), "one\n|three");
        assert_eq!(s.register(), "two\n");
        s.keys("p");
        assert_eq!(s.marked(), "one\nthree\n|two");
        s.keys("kP");
        assert_eq!(s.marked(), "one\n|two\nthree\ntwo");

        check("one\n|two", "dd", "|one");
        check("|one", "dd", "|");
        check("|a\nb\nc\nd", "2dd", "|c\nd");
        check("|a\nb\nc\nd", "dj", "|c\nd");
        check("a\nb\n|c\nd", "dk", "a\n|d");
        check("a\nb\n|c\nd", "dG", "a\n|b");
        check("a\nb\n|c\nd", "dgg", "|d");
    }

    #[test]
    fn yank_and_paste() {
        let mut s = session("SELECT |a FROM t");
        s.keys("yw");
        assert_eq!(s.register(), "a ");
        assert_eq!(s.marked(), "SELECT |a FROM t");
        s.keys("$p");
        assert_eq!(s.marked(), "SELECT a FROM ta| ");
        s.keys("0P");
        assert_eq!(s.marked(), "a| SELECT a FROM ta ");

        let mut s = session("|x\ny");
        s.keys("yyj3p");
        assert_eq!(s.marked(), "x\ny\n|x\nx\nx");
        let mut s = session("a|b");
        s.keys("yyp");
        assert_eq!(s.marked(), "ab\n|ab");
        let mut s = session("|abc");
        s.keys("yl3p");
        assert_eq!(s.marked(), "aaa|abc");
    }

    #[test]
    fn changing_and_inserting() {
        check("SELECT |a FROM t", "cwcol⎋", "SELECT co|l FROM t");
        check("SELECT |a FROM t", "ciwx⎋", "SELECT |x FROM t");
        check("SELECT a |FROM t", "cbx⎋", "SELECT |xFROM t");
        check("  SEL|ECT", "ccx⎋", "  |x");
        check("  SEL|ECT", "Sx⎋", "  |x");
        check("SEL|ECT", "Cx⎋", "SEL|x");
        check("SEL|ECT", "sx⎋", "SEL|xCT");
        check("SEL|ECT", "ix⎋", "SEL|xECT");
        check("SEL|ECT", "ax⎋", "SELE|xCT");
        check("  SEL|ECT", "Ix⎋", "  |xSELECT");
        check("SEL|ECT", "Ax⎋", "SELECT|x");
        check("  a|b\nc", "ox⎋", "  ab\n  |x\nc");
        check("  a|b\nc", "Ox⎋", "  |x\n  ab\nc");
        check("|ab", "i⎋", "|ab");
    }

    #[test]
    fn text_objects() {
        check("where a = 'v|alue' and b", "ci'x⎋", "where a = '|x' and b");
        check("where a = 'v|alue' and b", "da'", "where a = | and b");
        check("count(a, f(|b))", "di(", "count(a, f(|))");
        check("count(a, |f(b))", "dib", "count(|)");
        check("count(a, |f(b))", "da(", "coun|t");
        check("x {\n  |a\n}", "di{", "x {|}");
        check("select |abc from", "daw", "select |from");
        check("select |abc", "daw", "selec|t");
        check("select \"col|umn\" from", "yi\"", "select \"|column\" from");
    }

    #[test]
    fn replace_toggle_join_and_indent() {
        check("SEL|ECT", "rx", "SEL|xCT");
        check("SEL|ECT", "3rx", "SELxx|x");
        check("SEL|ECT", "9rx", "SEL|ECT");
        check("|select", "3~", "SEL|ect");
        check("|select\n   a,\n   b", "J", "select| a,\n   b");
        check("|select\n   a,\n   b", "3J", "select a,| b");
        check("|f(\n)", "J", "f(|)");
        check("|a\nb", ">>", "\t|a\nb");
        check("|a\nb", "2>>", "\t|a\n\tb");
        check("|a\n\nb", ">2j", "\t|a\n\n\tb");
        check("\t|a\n    b", "<j", "|a\nb");
    }

    #[test]
    fn visual_mode() {
        let mut s = session("SELECT |abc FROM t");
        s.keys("vlld");
        assert_eq!(s.marked(), "SELECT | FROM t");
        assert_eq!(s.vim.mode, Mode::Normal);
        assert_eq!(s.register(), "abc");

        check("SELECT |abc FROM t", "veU", "SELECT |ABC FROM t");
        check("SELECT |abc FROM t", "vecx⎋", "SELECT |x FROM t");
        check("a\n|b\nc\nd", "Vjd", "a\n|d");
        check("a\n|b\nc\nd", "Vj>", "a\n\t|b\n\tc\nd");
        check("a\n|b\nc", "VjJ", "a\nb| c");
        check("f(|a, b)", "vi(y", "f(|a, b)");

        let mut s = session("SELECT |abc");
        s.keys("vlo");
        assert_eq!((s.anchor, s.cursor), (8, 7));
        s.keys("⎋");
        assert_eq!(s.vim.mode, Mode::Normal);
    }

    #[test]
    fn undo_redo_and_repeat() {
        let mut s = session("|a b c d");
        s.keys("dw");
        assert_eq!(s.marked(), "|b c d");
        s.keys("..");
        assert_eq!(s.marked(), "|d");
        s.keys("u");
        assert_eq!(s.text, "c d");
        assert!(s.vim.mode == Mode::Normal);
        s.keys("2u");
        assert_eq!(s.text, "a b c d");
        s.keys("®");
        assert_eq!(s.text, "b c d");

        check("|a a a", "cwbb⎋w.", "bb b|b a");
        check("|a\nb\nc", "Ax;⎋j.j.", "ax;\nbx;\ncx|;");
        check("|a b c d e", "dw2.", "|d e");
        check("|abcdef", "x3.", "|ef");
    }

    #[test]
    fn counts_and_invalid_sequences() {
        check("|abc", "dz", "|abc");
        check("|abc", "q", "|abc");
        check("|abc", "d⎋l", "a|bc");
        check("|a b c d e f", "2d2w", "|e f");
        let mut s = session("|abc");
        s.keys("2d");
        assert_eq!(s.vim.pending(), "2d");
        s.keys("⎋");
        assert_eq!(s.vim.pending(), "");
    }

    #[test]
    fn unicode_is_kept_on_char_boundaries() {
        check("|é漢字 x", "l", "é|漢字 x");
        check("|é漢字 x", "dw", "|x");
        check("é漢|字", "x", "é|漢");
        check("|naïve", "~~~", "NAÏ|ve");
        check("é|x", "vhd", "|");
    }

    #[test]
    fn empty_buffer_is_safe() {
        for keys in [
            "x", "dd", "p", "J", "w", "b", "e", "G", "}", "{", "%", "ciw", "~", "u", "vd", ">>",
            "D", "o⎋",
        ] {
            let mut s = session("|");
            s.keys(keys);
            assert!(s.cursor <= s.text.len(), "{keys}");
        }
        let mut s = session("|");
        let mut buf = Buffer::new(&mut s.text, s.cursor, &mut s.history);
        s.vim.key(&mut buf, Key::SelectAll);
        assert_eq!(s.vim.mode, Mode::Normal);
        assert_eq!((buf.anchor, buf.cursor), (0, 0));
    }

    #[test]
    fn normal_key_maps_select_all_and_passes_command_shortcuts() {
        use egui::{Key as K, Modifiers as M};
        // Native macOS menu synthesis (`Modifiers::COMMAND`), hardware macOS
        // `⌘A`, and Windows/Linux `Ctrl+A` all map to `Key::SelectAll`.
        assert!(matches!(
            normal_key(K::A, M::COMMAND),
            Mapping::Key(Key::SelectAll)
        ));
        assert!(matches!(
            normal_key(K::A, M::MAC_CMD | M::COMMAND),
            Mapping::Key(Key::SelectAll)
        ));
        assert!(matches!(
            normal_key(K::A, M::CTRL | M::COMMAND),
            Mapping::Key(Key::SelectAll)
        ));
        // macOS physical `Ctrl+A` (`command: false`) and `Cmd+Shift+A` still pass through.
        assert!(matches!(normal_key(K::A, M::CTRL), Mapping::Pass));
        assert!(matches!(
            normal_key(K::A, M::COMMAND | M::SHIFT),
            Mapping::Pass
        ));
        // Native macOS menu `Undo` / `Redo` (`Modifiers::COMMAND`) pass through,
        // while `Ctrl+R` and `Ctrl+[` remain Vim Redo and Escape on every OS.
        assert!(matches!(normal_key(K::Z, M::COMMAND), Mapping::Pass));
        assert!(matches!(
            normal_key(K::Z, M::COMMAND | M::SHIFT),
            Mapping::Pass
        ));
        assert!(matches!(
            normal_key(K::R, M::CTRL | M::COMMAND),
            Mapping::Key(Key::Redo)
        ));
        assert!(matches!(
            normal_key(K::OpenBracket, M::CTRL | M::COMMAND),
            Mapping::Key(Key::Escape)
        ));
    }
}
