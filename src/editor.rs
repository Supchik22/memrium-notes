//! The note editor: Markdown kept as lines of text, shown the way it reads. Headings are large, `- ` is a bullet,
//! `- [ ] ` a round box that ticks, `**bold**` is bold; the marks of a line show (faintly) only while the caret is on it,
//! and the marks at a line's start (the bullet, the box) are never text: the caret stops after them and Backspace there
//! takes them away, as in Apple Notes. Pictures (`![](...)`) are drawn as pictures and attached files as cards.
//!
//! Positions are (line, character). The layout of the last frame (rows of words with the x of every character) is
//! kept, so the keyboard's Up/Down and the pointer find their places in it.

use crate::md::{self, style, Block};
use crate::pics::Pics;
use chebrium::app::{KeyEvent, Keysym, Modifiers};
use chebrium::draw::Align;
use chebrium::ui::{inside, Cursor, Ui};
use chebrium::widgets;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The widest the text runs, however wide the window is.
const MAX_W: f32 = 740.0;
/// How far list items go in per level, and where their text starts.
const INDENT: f32 = 22.0;
const LIST_X: f32 = 26.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

impl Pos {
    pub fn new(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }
}

fn nchars(s: &str) -> usize {
    s.chars().count()
}

fn byte(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map_or(s.len(), |(i, _)| i)
}

fn slice(s: &str, a: usize, b: usize) -> &str {
    &s[byte(s, a)..byte(s, b.max(a))]
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Typing,
    Deleting,
    Other,
}

/// What a key did, for what the program must do about it.
#[derive(Debug, PartialEq)]
pub enum KeyDone {
    /// not the editor's key
    Ignored,
    Done,
    Copy(String),
    Paste,
}

/// What the pointer asked of the program.
#[derive(Default, Debug)]
pub struct Out {
    /// a link or an attached file to open (a web address, or a path)
    pub open: Option<String>,
    /// a tag that was clicked
    pub tag: Option<String>,
    /// a `[[Title]]` link that was clicked: the title of the note to open
    pub note: Option<String>,
    /// the editor was pressed (it takes the keyboard)
    pub focus: bool,
}

// ------------------------------------------------------------------------------------------------------ layout

#[derive(Clone, Debug)]
struct Piece {
    /// from the column's left
    x: f32,
    start: usize,
    end: usize,
    style: u8,
    mark: bool,
    /// the x of each place between characters from `start` to `end`, from the piece's left
    xs: Vec<f32>,
}

impl Piece {
    fn w(&self) -> f32 {
        self.xs.last().copied().unwrap_or(0.0)
    }
}

#[derive(Clone, Debug)]
struct Row {
    /// from the line's top
    y: f32,
    h: f32,
    pieces: Vec<Piece>,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug)]
struct Shape {
    h: f32,
    size: f32,
    bold: bool,
    /// where the text starts (after a bullet or a box)
    x0: f32,
    rows: Vec<Row>,
    /// a picture's or a file card's place, from the line's top-left
    media: Option<[f32; 4]>,
}

struct Placed {
    y: f32,
    shape: Rc<Shape>,
}

fn metrics(b: &Block) -> (f32, bool, f32) {
    match b {
        Block::Heading(1) => (26.0, true, 10.0),
        Block::Heading(2) => (20.0, true, 8.0),
        Block::Heading(_) => (17.0, true, 6.0),
        Block::Code => (13.5, false, 0.0),
        _ => (15.0, false, 0.0),
    }
}

fn text_x(info: &md::Line) -> f32 {
    match info.block {
        Block::Bullet | Block::Number(_) | Block::Check(_) => info.indent as f32 * INDENT + LIST_X,
        Block::Quote => 16.0,
        Block::Code => 12.0,
        _ => 0.0,
    }
}

/// The x of every place between the characters of `s` drawn at `size`.
fn places(ui: &mut Ui<'_>, s: &[char], size: f32, bold: bool) -> Vec<f32> {
    let mut xs = Vec::with_capacity(s.len() + 1);
    xs.push(0.0);
    let mut t = String::new();
    for c in s {
        t.push(*c);
        xs.push(ui.measure_raw(&t, size, bold));
    }
    xs
}

fn shape(ui: &mut Ui<'_>, text: &str, info: &md::Line, width: f32, caret: bool, media: Option<(f32, f32)>) -> Shape {
    let (size, bold, gap) = metrics(&info.block);
    let heading = matches!(info.block, Block::Heading(_));
    let lh = (size * if heading { 1.3 } else { 1.55 }).round();
    let x0 = text_x(info);
    let is_media = matches!(info.block, Block::Image(_) | Block::File(..) | Block::Rule);
    let chars: Vec<char> = text.chars().collect();
    let avail = (width - x0).max(40.0);
    let mut y = gap;
    let mut rows: Vec<Row> = Vec::new();
    if !is_media || caret {
        let spans = if is_media { vec![md::Span { start: 0, end: chars.len(), style: 0, mark: true }] } else { md::spans(text, info.prefix, info.block == Block::Code) };
        let first = info.prefix.min(chars.len());
        rows.push(Row { y, h: lh, pieces: Vec::new(), start: first, end: first });
        let mut x = 0.0f32;
        for sp in spans.iter().filter(|s| caret || !s.mark) {
            let b = bold || sp.style & style::BOLD != 0;
            let sz = if sp.style & style::CODE != 0 && info.block != Block::Code { size * 0.93 } else { size };
            let mut i = sp.start;
            while i < sp.end {
                // a word and the spaces after it
                let mut j = i;
                while j < sp.end && !chars[j].is_whitespace() {
                    j += 1;
                }
                while j < sp.end && chars[j].is_whitespace() {
                    j += 1;
                }
                let j = j.max(i + 1);
                let xs = places(ui, &chars[i..j], sz, b);
                let solid = chars[i..j].iter().rposition(|c| !c.is_whitespace()).map_or(0, |k| k + 1);
                let fit_w = xs[solid];
                if x + fit_w > avail && x > 0.0 {
                    let ry = rows.last().map_or(y, |r| r.y + r.h);
                    rows.push(Row { y: ry, h: lh, pieces: Vec::new(), start: i, end: i });
                    x = 0.0;
                }
                if fit_w > avail {
                    // a word longer than the line: cut it where it no longer fits
                    let cut = xs.iter().position(|v| *v > avail - x).map_or(j - i, |k| k.saturating_sub(1).max(1));
                    let part = xs[..=cut].to_vec();
                    let row = rows.last_mut().unwrap();
                    row.pieces.push(Piece { x: x0 + x, start: i, end: i + cut, style: sp.style, mark: sp.mark, xs: part });
                    row.end = i + cut;
                    let ry = row.y + row.h;
                    rows.push(Row { y: ry, h: lh, pieces: Vec::new(), start: i + cut, end: i + cut });
                    x = 0.0;
                    i += cut;
                    continue;
                }
                let row = rows.last_mut().unwrap();
                if row.pieces.is_empty() {
                    row.start = i;
                }
                let w = *xs.last().unwrap();
                row.pieces.push(Piece { x: x0 + x, start: i, end: j, style: sp.style, mark: sp.mark, xs });
                row.end = j;
                x += w;
                i = j;
            }
        }
        y = rows.last().map_or(y, |r| r.y + r.h);
    }
    let mut media_rect = None;
    match &info.block {
        Block::Image(_) => {
            let (w, h) = media.unwrap_or((width.min(320.0), 120.0));
            let k = (width / w).min(380.0 / h).min(1.0);
            let r = [0.0, y + 4.0, (w * k).round(), (h * k).round()];
            y = r[1] + r[3] + 8.0;
            media_rect = Some(r);
        }
        Block::File(..) => {
            let r = [0.0, y + 4.0, width.min(380.0), 54.0];
            y = r[1] + r[3] + 6.0;
            media_rect = Some(r);
        }
        Block::Rule => {
            media_rect = Some([0.0, y + 9.0, width, 1.0]);
            y += 19.0;
        }
        _ => {}
    }
    Shape { h: y + if heading { 2.0 } else { 0.0 }, size, bold, x0, rows, media: media_rect }
}

// ------------------------------------------------------------------------------------------------------ the editor

pub struct Editor {
    pub lines: Vec<String>,
    info: Vec<md::Line>,
    pub cur: Pos,
    pub anchor: Option<Pos>,
    undo: Vec<(Vec<String>, Pos)>,
    redo: Vec<(Vec<String>, Pos)>,
    last: (Kind, Instant),
    /// changed since it was saved
    pub dirty: bool,
    pub edited: Instant,
    pub scroll: f32,
    /// the x the caret keeps while it goes up and down
    goal: Option<f32>,
    /// scroll so that the caret is seen
    reveal: bool,
    lay: Vec<Placed>,
    /// the column's left on the screen, and its top (content 0) as of the last frame
    origin: [f32; 2],
    width: f32,
    cache: HashMap<u64, Rc<Shape>>,
    /// the folder of the note (pictures are found from it)
    pub dir: PathBuf,
    dragging: bool,
    /// the caret moved or text changed this frame: draw it solid
    pub moved: Instant,
}

impl Editor {
    pub fn new(text: &str, dir: PathBuf) -> Editor {
        let mut lines: Vec<String> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()).collect();
        // the file's last newline is no line of its own
        if lines.len() > 1 && lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let info = md::lines(&lines);
        let mut e = Editor {
            lines,
            info,
            cur: Pos::default(),
            anchor: None,
            undo: Vec::new(),
            redo: Vec::new(),
            last: (Kind::Other, Instant::now()),
            dirty: false,
            edited: Instant::now(),
            scroll: 0.0,
            goal: None,
            reveal: false,
            lay: Vec::new(),
            origin: [0.0; 2],
            width: 600.0,
            cache: HashMap::new(),
            dir,
            dragging: false,
            moved: Instant::now(),
        };
        e.cur = Pos::new(0, e.lines[0].chars().count());
        e
    }

    pub fn text(&self) -> String {
        let mut s = self.lines.join("\n");
        s.push('\n');
        s
    }

    pub fn info(&self, line: usize) -> &md::Line {
        &self.info[line]
    }

    fn reparse(&mut self) {
        self.info = md::lines(&self.lines);
    }

    fn len(&self, line: usize) -> usize {
        nchars(&self.lines[line])
    }

    /// The first place the caret may be on a line (after its bullet or box).
    fn min_col(&self, line: usize) -> usize {
        self.info[line].prefix.min(self.len(line))
    }

    fn clamp(&self, p: Pos) -> Pos {
        let line = p.line.min(self.lines.len() - 1);
        Pos::new(line, p.col.clamp(self.min_col(line), self.len(line)))
    }

    pub fn set_caret(&mut self, p: Pos) {
        self.cur = self.clamp(p);
        self.anchor = None;
        self.reveal = true;
        self.moved = Instant::now();
    }

    /// The selection, start first.
    pub fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        (a != self.cur).then(|| if a < self.cur { (a, self.cur) } else { (self.cur, a) })
    }

    pub fn selected_text(&self) -> String {
        let Some((a, b)) = self.selection() else { return String::new() };
        if a.line == b.line {
            return slice(&self.lines[a.line], a.col, b.col).to_string();
        }
        let mut s = slice(&self.lines[a.line], a.col, usize::MAX).to_string();
        for l in &self.lines[a.line + 1..b.line] {
            s.push('\n');
            s += l;
        }
        s.push('\n');
        s += slice(&self.lines[b.line], 0, b.col);
        s
    }

    fn snapshot(&mut self, kind: Kind) {
        let now = Instant::now();
        let joined = kind != Kind::Other && kind == self.last.0 && now.duration_since(self.last.1) < Duration::from_millis(1500);
        if !joined {
            self.undo.push((self.lines.clone(), self.cur));
            if self.undo.len() > 300 {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last = (kind, now);
    }

    fn changed(&mut self) {
        self.reparse();
        self.dirty = true;
        self.edited = Instant::now();
        self.moved = self.edited;
        self.reveal = true;
        self.goal = None;
    }

    pub fn undo(&mut self) {
        if let Some((lines, cur)) = self.undo.pop() {
            self.redo.push((std::mem::replace(&mut self.lines, lines), self.cur));
            self.cur = cur;
            self.anchor = None;
            self.last = (Kind::Other, Instant::now());
            self.changed();
            self.cur = self.clamp(self.cur);
        }
    }

    pub fn redo(&mut self) {
        if let Some((lines, cur)) = self.redo.pop() {
            self.undo.push((std::mem::replace(&mut self.lines, lines), self.cur));
            self.cur = cur;
            self.anchor = None;
            self.last = (Kind::Other, Instant::now());
            self.changed();
            self.cur = self.clamp(self.cur);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Take the selected text out; true when there was some.
    fn cut_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection() else {
            self.anchor = None;
            return false;
        };
        let tail = slice(&self.lines[b.line], b.col, usize::MAX).to_string();
        let head = slice(&self.lines[a.line], 0, a.col).to_string();
        self.lines.splice(a.line..=b.line, [head + &tail]);
        self.cur = a;
        self.anchor = None;
        true
    }

    /// Type or paste `text` where the caret is (over the selection).
    pub fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if text.is_empty() {
            return;
        }
        self.snapshot(if text.chars().count() == 1 && text != "\n" && text != " " { Kind::Typing } else { Kind::Other });
        self.cut_selection();
        let p = self.clamp(self.cur);
        let line = &self.lines[p.line];
        let (head, tail) = (slice(line, 0, p.col).to_string(), slice(line, p.col, usize::MAX).to_string());
        let parts: Vec<&str> = text.split('\n').collect();
        let mut new: Vec<String> = Vec::with_capacity(parts.len());
        for (i, part) in parts.iter().enumerate() {
            let mut l = if i == 0 { head.clone() } else { String::new() };
            l += part;
            new.push(l);
        }
        let last = new.len() - 1;
        let col = nchars(&new[last]);
        new[last] += &tail;
        self.lines.splice(p.line..=p.line, new);
        self.cur = Pos::new(p.line + last, col);
        self.changed();
    }

    /// Enter: a new line, going on with the list the caret is in (or ending it on an empty item).
    pub fn newline(&mut self) {
        self.snapshot(Kind::Other);
        self.cut_selection();
        let p = self.clamp(self.cur);
        let info = self.info[p.line].clone();
        let line = self.lines[p.line].clone();
        let content_empty = nchars(&line) <= info.prefix;
        if (info.is_list() || info.block == Block::Quote) && content_empty {
            // Enter on an empty item: one level out, or out of the list
            if info.indent > 0 && info.is_list() {
                let lead = line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                let drop = if line.starts_with('\t') { 1 } else { 2.min(lead) };
                self.lines[p.line] = slice(&line, drop, usize::MAX).to_string();
                self.cur = Pos::new(p.line, p.col.saturating_sub(drop));
            } else {
                self.lines[p.line] = String::new();
                self.cur = Pos::new(p.line, 0);
            }
            self.changed();
            return;
        }
        let lead: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let bullet = line.trim_start().chars().next().unwrap_or('-');
        let next = match info.block {
            Block::Bullet => format!("{lead}{bullet} "),
            Block::Check(_) => format!("{lead}{bullet} [ ] "),
            Block::Number(n) => format!("{lead}{}. ", n + 1),
            Block::Quote => "> ".to_string(),
            Block::Code => lead,
            _ => String::new(),
        };
        let col = p.col.max(info.prefix.min(nchars(&line)));
        let (head, tail) = (slice(&line, 0, col).to_string(), slice(&line, col, usize::MAX).to_string());
        // Enter before the text of a heading or a picture leaves it whole and opens a line above
        if col == info.prefix && info.prefix > 0 && !tail.is_empty() && !info.is_list() || matches!(info.block, Block::Image(_) | Block::File(..)) && col == 0 && !line.is_empty() {
            self.lines.insert(p.line, String::new());
            self.cur = Pos::new(p.line + 1, col);
            self.changed();
            return;
        }
        let n = nchars(&next);
        self.lines[p.line] = head;
        self.lines.insert(p.line + 1, next + &tail);
        self.cur = Pos::new(p.line + 1, n);
        self.changed();
    }

    /// Backspace (with Ctrl: the word before).
    pub fn backspace(&mut self, word: bool) {
        if self.selection().is_some() {
            self.snapshot(Kind::Other);
            self.cut_selection();
            self.changed();
            return;
        }
        let p = self.clamp(self.cur);
        let info = self.info[p.line].clone();
        if p.col == info.prefix && info.prefix > 0 {
            // at the start of an item's text: one level out, else the bullet or the box goes
            self.snapshot(Kind::Other);
            let line = self.lines[p.line].clone();
            if info.is_list() && info.indent > 0 {
                let drop = if line.starts_with('\t') { 1 } else { 2 };
                self.lines[p.line] = slice(&line, drop, usize::MAX).to_string();
                self.cur = Pos::new(p.line, p.col - drop);
            } else {
                self.lines[p.line] = slice(&line, info.prefix, usize::MAX).to_string();
                self.cur = Pos::new(p.line, 0);
            }
            self.changed();
            return;
        }
        if p.col == 0 {
            if p.line == 0 {
                return;
            }
            self.snapshot(Kind::Other);
            let prev = p.line - 1;
            if matches!(self.info[prev].block, Block::Image(_) | Block::File(..)) {
                // a picture before: an empty line goes, else the picture does
                if self.lines[p.line].is_empty() {
                    self.lines.remove(p.line);
                    self.cur = Pos::new(prev, self.len(prev));
                } else {
                    self.lines.remove(prev);
                    self.cur = Pos::new(prev, 0);
                }
            } else {
                let col = self.len(prev);
                let line = self.lines.remove(p.line);
                self.lines[prev] += &line;
                self.cur = Pos::new(prev, col);
            }
            self.changed();
            return;
        }
        self.snapshot(Kind::Deleting);
        let from = if word { self.word_left(p).col.max(info.prefix.min(p.col)) } else { p.col - 1 };
        let line = &self.lines[p.line];
        self.lines[p.line] = slice(line, 0, from).to_string() + slice(line, p.col, usize::MAX);
        self.cur = Pos::new(p.line, from);
        self.changed();
    }

    /// Delete (with Ctrl: the word after).
    pub fn delete(&mut self, word: bool) {
        if self.selection().is_some() {
            self.snapshot(Kind::Other);
            self.cut_selection();
            self.changed();
            return;
        }
        let p = self.clamp(self.cur);
        if p.col >= self.len(p.line) {
            if p.line + 1 >= self.lines.len() {
                return;
            }
            self.snapshot(Kind::Other);
            let next = p.line + 1;
            if matches!(self.info[next].block, Block::Image(_) | Block::File(..)) {
                self.lines.remove(next);
            } else {
                // the next line's bullet does not come along
                let skip = self.info[next].prefix;
                let tail = slice(&self.lines[next], skip, usize::MAX).to_string();
                self.lines.remove(next);
                self.lines[p.line] += &tail;
            }
            self.changed();
            return;
        }
        self.snapshot(Kind::Deleting);
        let to = if word { self.word_right(p).col } else { p.col + 1 };
        let line = &self.lines[p.line];
        self.lines[p.line] = slice(line, 0, p.col).to_string() + slice(line, to, usize::MAX);
        self.changed();
    }

    fn word_left(&self, p: Pos) -> Pos {
        let chars: Vec<char> = self.lines[p.line].chars().collect();
        let mut i = p.col.min(chars.len());
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        let word = i > 0 && chars[i - 1].is_alphanumeric();
        while i > 0 && !chars[i - 1].is_whitespace() && chars[i - 1].is_alphanumeric() == word {
            i -= 1;
        }
        Pos::new(p.line, i)
    }

    fn word_right(&self, p: Pos) -> Pos {
        let chars: Vec<char> = self.lines[p.line].chars().collect();
        let mut i = p.col.min(chars.len());
        let word = i < chars.len() && chars[i].is_alphanumeric();
        while i < chars.len() && !chars[i].is_whitespace() && chars[i].is_alphanumeric() == word {
            i += 1;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        Pos::new(p.line, i)
    }

    /// Move the caret to `to`, keeping the other end of the selection when `extend`.
    fn go(&mut self, to: Pos, extend: bool) {
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cur);
            }
        } else {
            self.anchor = None;
        }
        self.cur = self.clamp(to);
        self.reveal = true;
        self.moved = Instant::now();
    }

    pub fn select_all(&mut self) {
        let last = self.lines.len() - 1;
        self.anchor = Some(Pos::new(0, 0));
        self.cur = Pos::new(last, self.len(last));
    }

    fn select_word(&mut self, p: Pos) {
        let chars: Vec<char> = self.lines[p.line].chars().collect();
        let (mut a, mut b) = (p.col.min(chars.len()), p.col.min(chars.len()));
        while a > 0 && chars[a - 1].is_alphanumeric() {
            a -= 1;
        }
        while b < chars.len() && chars[b].is_alphanumeric() {
            b += 1;
        }
        self.anchor = Some(Pos::new(p.line, a.max(self.min_col(p.line))));
        self.cur = Pos::new(p.line, b);
    }

    fn step_left(&self, p: Pos, word: bool) -> Pos {
        if p.col > self.min_col(p.line) {
            if word {
                Pos::new(p.line, self.word_left(p).col.max(self.min_col(p.line)))
            } else {
                Pos::new(p.line, p.col - 1)
            }
        } else if p.line > 0 {
            Pos::new(p.line - 1, self.len(p.line - 1))
        } else {
            p
        }
    }

    fn step_right(&self, p: Pos, word: bool) -> Pos {
        if p.col < self.len(p.line) {
            if word {
                self.word_right(p)
            } else {
                Pos::new(p.line, p.col + 1)
            }
        } else if p.line + 1 < self.lines.len() {
            Pos::new(p.line + 1, self.min_col(p.line + 1))
        } else {
            p
        }
    }

    // ------------------------------------------------------------------------------------------ formatting

    /// Wrap the selection in `mark` (`**` bold, `*` italic, `~~`, `==`, `` ` ``), or take it off when it is there;
    /// with nothing selected, the word under the caret (or a pair to type into).
    pub fn toggle_inline(&mut self, mark: &str) {
        self.snapshot(Kind::Other);
        let m = nchars(mark);
        if self.selection().is_none() {
            let p = self.clamp(self.cur);
            self.select_word(p);
            if self.selection().is_none() {
                let line = &self.lines[p.line];
                self.lines[p.line] = format!("{}{mark}{mark}{}", slice(line, 0, p.col), slice(line, p.col, usize::MAX));
                self.cur = Pos::new(p.line, p.col + m);
                self.anchor = None;
                self.changed();
                return;
            }
        }
        let (a, b) = self.selection().unwrap();
        for li in a.line..=b.line {
            let line = self.lines[li].clone();
            let lo = if li == a.line { a.col } else { self.info[li].prefix.min(nchars(&line)) };
            let hi = if li == b.line { b.col } else { nchars(&line) };
            if hi <= lo {
                continue;
            }
            let before = slice(&line, lo.saturating_sub(m), lo) == mark && lo >= m;
            let after = slice(&line, hi, hi + m) == mark;
            let inner = slice(&line, lo, hi);
            let (new, shift_lo, shift_hi): (String, isize, isize) = if before && after {
                (format!("{}{inner}{}", slice(&line, 0, lo - m), slice(&line, hi + m, usize::MAX)), -(m as isize), -(m as isize))
            } else if inner.starts_with(mark) && inner.ends_with(mark) && nchars(inner) >= 2 * m {
                (format!("{}{}{}", slice(&line, 0, lo), slice(&line, lo + m, hi - m), slice(&line, hi, usize::MAX)), 0, -2 * m as isize)
            } else {
                (format!("{}{mark}{inner}{mark}{}", slice(&line, 0, lo), slice(&line, hi, usize::MAX)), m as isize, m as isize)
            };
            self.lines[li] = new;
            let fix = |p: &mut Pos, lo_side: bool| {
                if p.line == li {
                    let d = if lo_side { shift_lo } else { shift_hi };
                    p.col = (p.col as isize + d).max(0) as usize;
                }
            };
            let (mut na, mut nb) = (a, b);
            fix(&mut na, true);
            fix(&mut nb, false);
            if self.cur == b {
                self.cur = if self.cur.line == li { nb } else { self.cur };
                if let Some(an) = self.anchor.as_mut() {
                    if an.line == li {
                        *an = na;
                    }
                }
            } else {
                self.cur = if self.cur.line == li { na } else { self.cur };
                if let Some(an) = self.anchor.as_mut() {
                    if an.line == li {
                        *an = nb;
                    }
                }
            }
        }
        self.changed();
    }

    /// The prefix a line of `block` starts with (`n` for a numbered item).
    fn prefix_of(block: &Block, n: u32) -> String {
        match block {
            Block::Heading(l) => format!("{} ", "#".repeat(*l as usize)),
            Block::Bullet => "- ".into(),
            Block::Number(_) => format!("{n}. "),
            Block::Check(_) => "- [ ] ".into(),
            Block::Quote => "> ".into(),
            _ => String::new(),
        }
    }

    /// Make the lines of the selection (or the caret's line) headings, list items, checklist items, quotes or body
    /// text; when they all are that already, they become body text.
    pub fn set_block(&mut self, want: Block) {
        self.snapshot(Kind::Other);
        let (a, b) = self.selection().unwrap_or((self.cur, self.cur));
        let same = |x: &Block, y: &Block| std::mem::discriminant(x) == std::mem::discriminant(y) && (!matches!(x, Block::Heading(_)) || x == y);
        let all = (a.line..=b.line).all(|l| same(&self.info[l].block, &want));
        let want = if all { Block::Plain } else { want };
        let mut n = 1;
        for li in a.line..=b.line {
            let info = self.info[li].clone();
            if matches!(info.block, Block::Image(_) | Block::File(..) | Block::Rule | Block::Code) {
                continue;
            }
            let line = self.lines[li].clone();
            let keep_lead = info.is_list() && matches!(want, Block::Bullet | Block::Number(_) | Block::Check(_));
            let lead: String = if keep_lead { line.chars().take_while(|c| *c == ' ' || *c == '\t').collect() } else { String::new() };
            let new_prefix = lead + &Self::prefix_of(&want, n);
            n += 1;
            let rest = slice(&line, info.prefix, usize::MAX);
            let delta = nchars(&new_prefix) as isize - info.prefix as isize;
            self.lines[li] = new_prefix + rest;
            for p in [Some(&mut self.cur), self.anchor.as_mut()].into_iter().flatten() {
                if p.line == li {
                    p.col = (p.col as isize + delta).max(0) as usize;
                }
            }
        }
        self.changed();
        self.cur = self.clamp(self.cur);
    }

    /// Tick or untick the checklist item on `line`.
    pub fn toggle_check(&mut self, line: usize) {
        let Block::Check(done) = self.info[line].block else { return };
        self.snapshot(Kind::Other);
        let l = self.lines[line].clone();
        let at = l.find('[').unwrap_or(0);
        let mut s = l.clone();
        s.replace_range(at + 1..at + 2, if done { " " } else { "x" });
        self.lines[line] = s;
        self.changed();
        self.reveal = false;
    }

    /// Tab / Shift+Tab on list items: a level in or out.
    pub fn indent(&mut self, out: bool) -> bool {
        let (a, b) = self.selection().unwrap_or((self.cur, self.cur));
        if !(a.line..=b.line).any(|l| self.info[l].is_list()) {
            return false;
        }
        self.snapshot(Kind::Other);
        for li in a.line..=b.line {
            if !self.info[li].is_list() {
                continue;
            }
            let line = self.lines[li].clone();
            let delta: isize = if out {
                let lead = line.chars().take_while(|c| *c == ' ').count().min(2);
                let tab = line.starts_with('\t');
                let d = if tab { 1 } else { lead };
                self.lines[li] = slice(&line, d, usize::MAX).to_string();
                -(d as isize)
            } else {
                self.lines[li] = format!("  {line}");
                2
            };
            for p in [Some(&mut self.cur), self.anchor.as_mut()].into_iter().flatten() {
                if p.line == li {
                    p.col = (p.col as isize + delta).max(0) as usize;
                }
            }
        }
        self.changed();
        true
    }

    /// Put a line of its own (a picture, a file) after the caret's line, or in its place when that is empty.
    pub fn insert_line(&mut self, text: &str) {
        self.snapshot(Kind::Other);
        self.anchor = None;
        let p = self.clamp(self.cur);
        let empty = nchars(&self.lines[p.line]) <= self.info[p.line].prefix && !self.info[p.line].is_list() && p.line > 0;
        let at = if empty {
            self.lines[p.line] = text.to_string();
            p.line
        } else {
            self.lines.insert(p.line + 1, text.to_string());
            p.line + 1
        };
        // and an empty line after it to go on writing
        if at + 1 >= self.lines.len() || !self.lines[at + 1].is_empty() {
            self.lines.insert(at + 1, String::new());
        }
        self.cur = Pos::new(at + 1, 0);
        self.changed();
    }

    // ------------------------------------------------------------------------------------------ keyboard

    pub fn key(&mut self, ev: &KeyEvent, m: &Modifiers) -> KeyDone {
        let (ctrl, shift) = (m.ctrl, m.shift);
        let code = ev.raw_code;
        if ctrl && !m.alt {
            // by the key's place, so the shortcuts work on every layout
            match code {
                44 if shift => self.redo(),
                44 => self.undo(),
                21 => self.redo(),
                30 => self.select_all(),
                46 => {
                    let t = self.selected_text();
                    return if t.is_empty() { KeyDone::Done } else { KeyDone::Copy(t) };
                }
                45 if !shift => {
                    let t = self.selected_text();
                    if t.is_empty() {
                        return KeyDone::Done;
                    }
                    self.snapshot(Kind::Other);
                    self.cut_selection();
                    self.changed();
                    return KeyDone::Copy(t);
                }
                45 => self.toggle_inline("~~"),
                47 => return KeyDone::Paste,
                48 => self.toggle_inline("**"),
                23 => self.toggle_inline("*"),
                35 if shift => self.toggle_inline("=="),
                41 => self.toggle_inline("`"),
                38 if shift => self.set_block(Block::Check(false)),
                2 => self.set_block(Block::Heading(1)),
                3 => self.set_block(Block::Heading(2)),
                4 => self.set_block(Block::Heading(3)),
                11 => self.set_block(Block::Plain),
                _ => {}
            }
            let nav = matches!(ev.keysym, Keysym::Left | Keysym::Right | Keysym::Home | Keysym::End | Keysym::BackSpace | Keysym::Delete | Keysym::Up | Keysym::Down);
            if !nav {
                return if matches!(code, 44 | 21 | 30 | 48 | 23 | 41 | 2 | 3 | 4 | 11) || (shift && matches!(code, 45 | 35 | 38)) { KeyDone::Done } else { KeyDone::Ignored };
            }
        }
        let p = self.cur;
        match ev.keysym {
            Keysym::Left => {
                let to = if !shift && self.selection().is_some() { self.selection().unwrap().0 } else { self.step_left(p, ctrl) };
                self.go(to, shift);
                self.goal = None;
            }
            Keysym::Right => {
                let to = if !shift && self.selection().is_some() { self.selection().unwrap().1 } else { self.step_right(p, ctrl) };
                self.go(to, shift);
                self.goal = None;
            }
            Keysym::Up | Keysym::Down => {
                let to = if ctrl {
                    if ev.keysym == Keysym::Up { Pos::new(0, 0) } else { Pos::new(self.lines.len() - 1, usize::MAX) }
                } else {
                    self.vertical(p, ev.keysym == Keysym::Down)
                };
                self.go(to, shift);
            }
            Keysym::Page_Up | Keysym::Page_Down => {
                let mut to = p;
                for _ in 0..12 {
                    to = self.vertical(to, ev.keysym == Keysym::Page_Down);
                }
                self.go(to, shift);
            }
            Keysym::Home => {
                let to = if ctrl { Pos::new(0, 0) } else { self.row_edge(p, false) };
                self.go(to, shift);
                self.goal = None;
            }
            Keysym::End => {
                let to = if ctrl { Pos::new(self.lines.len() - 1, usize::MAX) } else { self.row_edge(p, true) };
                self.go(to, shift);
                self.goal = None;
            }
            Keysym::BackSpace => self.backspace(ctrl),
            Keysym::Delete | Keysym::KP_Delete => self.delete(ctrl),
            Keysym::Return | Keysym::KP_Enter => {
                if shift {
                    self.insert("\n");
                } else {
                    self.newline();
                }
            }
            Keysym::Tab | Keysym::ISO_Left_Tab => {
                let out = shift || ev.keysym == Keysym::ISO_Left_Tab;
                if !self.indent(out) && !out {
                    self.insert("\t");
                }
            }
            Keysym::Escape => {
                if self.anchor.is_some() {
                    self.anchor = None;
                } else {
                    return KeyDone::Ignored;
                }
            }
            _ => {
                if ctrl || m.alt {
                    return KeyDone::Ignored;
                }
                let Some(t) = ev.utf8.as_deref().filter(|t| t.chars().all(|c| !c.is_control()) && !t.is_empty()) else { return KeyDone::Ignored };
                self.insert(t);
            }
        }
        KeyDone::Done
    }

    // ------------------------------------------------------------------------------------------ places

    /// Which row of its line `p` is on.
    fn row_of(&self, p: Pos) -> Option<usize> {
        let rows = &self.lay.get(p.line)?.shape.rows;
        if rows.is_empty() {
            return None;
        }
        Some(rows.iter().position(|r| p.col < r.end).unwrap_or(rows.len() - 1))
    }

    /// The x of `p` in its row (from the column's left).
    fn x_of(&self, p: Pos) -> f32 {
        let Some(pl) = self.lay.get(p.line) else { return 0.0 };
        let Some(ri) = self.row_of(p) else { return pl.shape.x0 };
        let row = &pl.shape.rows[ri];
        let mut x = row.pieces.first().map_or(pl.shape.x0, |pc| pc.x);
        for pc in &row.pieces {
            if p.col >= pc.start && p.col <= pc.end {
                return pc.x + pc.xs[p.col - pc.start];
            }
            if pc.end <= p.col {
                x = pc.x + pc.w();
            }
        }
        x
    }

    /// The place in row `ri` of `line` nearest to `x`.
    fn in_row(&self, line: usize, ri: usize, x: f32) -> Pos {
        let Some(pl) = self.lay.get(line) else { return Pos::new(line, 0) };
        let rows = &pl.shape.rows;
        let Some(row) = rows.get(ri) else { return Pos::new(line, self.len(line)) };
        let last_row = ri + 1 == rows.len();
        for pc in &row.pieces {
            if x < pc.x + pc.w() {
                let k = (0..pc.xs.len()).min_by(|&a, &b| (pc.x + pc.xs[a] - x).abs().total_cmp(&(pc.x + pc.xs[b] - x).abs())).unwrap_or(0);
                let col = pc.start + k;
                // the end of a row that wraps is the start of the next one: stay before its last space
                return Pos::new(line, if col == row.end && !last_row { col.saturating_sub(1).max(row.start) } else { col });
            }
        }
        let end = if last_row { self.len(line).max(row.end) } else { row.end.saturating_sub(1).max(row.start) };
        Pos::new(line, end)
    }

    fn vertical(&mut self, p: Pos, down: bool) -> Pos {
        let x = match self.goal {
            Some(x) => x,
            None => self.x_of(p),
        };
        self.goal = Some(x);
        let ri = self.row_of(p).unwrap_or(0);
        let rows = self.lay.get(p.line).map_or(0, |pl| pl.shape.rows.len());
        if down {
            if ri + 1 < rows {
                return self.in_row(p.line, ri + 1, x);
            }
            if p.line + 1 >= self.lines.len() {
                return Pos::new(p.line, self.len(p.line));
            }
            self.in_row(p.line + 1, 0, x)
        } else {
            if ri > 0 {
                return self.in_row(p.line, ri - 1, x);
            }
            if p.line == 0 {
                return Pos::new(0, 0);
            }
            let n = self.lay.get(p.line - 1).map_or(1, |pl| pl.shape.rows.len().max(1));
            self.in_row(p.line - 1, n - 1, x)
        }
    }

    /// The start or the end of the row the caret is on.
    fn row_edge(&self, p: Pos, end: bool) -> Pos {
        let Some(ri) = self.row_of(p) else { return Pos::new(p.line, if end { usize::MAX } else { 0 }) };
        let rows = &self.lay[p.line].shape.rows;
        let r = &rows[ri];
        if end {
            Pos::new(p.line, if ri + 1 == rows.len() { usize::MAX } else { r.end.saturating_sub(1) })
        } else {
            Pos::new(p.line, r.start)
        }
    }

    /// The place under a point (content coordinates: x from the column's left, y from the content's top).
    fn pos_at(&self, x: f32, y: f32) -> Pos {
        if self.lay.is_empty() {
            return self.cur;
        }
        let li = self.lay.iter().rposition(|pl| pl.y <= y).unwrap_or(0);
        let pl = &self.lay[li];
        let rows = &pl.shape.rows;
        if rows.is_empty() {
            return Pos::new(li, self.len(li));
        }
        let ry = y - pl.y;
        let ri = rows.iter().position(|r| ry < r.y + r.h).unwrap_or(rows.len() - 1);
        self.in_row(li, ri, x)
    }

    // ------------------------------------------------------------------------------------------ drawing

    /// Lay out and draw the note in `rect`, and take the pointer there. `stamp` is the line of the date at the top.
    pub fn draw(&mut self, ui: &mut Ui<'_>, rect: [f32; 4], pics: &mut Pics, focused: bool, stamp: &str) -> Out {
        let mut out = Out::default();
        let (ink, accent) = (ui.ink, ui.accent);
        let pad = 28.0;
        let width = (rect[2] - pad * 2.0 - widgets::BAR_ZONE).clamp(120.0, MAX_W);
        let left = rect[0] + ((rect[2] - width) / 2.0).max(pad);
        self.width = width;
        // ---- the layout of every line (kept from frame to frame while nothing changes)
        if self.cache.len() > 6000 {
            self.cache.clear();
        }
        let top_gap = 44.0;
        let mut y = top_gap;
        let mut lay = Vec::with_capacity(self.lines.len());
        for li in 0..self.lines.len() {
            let info = &self.info[li];
            let caret = focused && (li == self.cur.line || self.selection().is_some_and(|(a, b)| a.line <= li && li <= b.line));
            let media = match &info.block {
                Block::Image(p) => {
                    let path = crate::store::resolve(&self.dir, p);
                    pics.get(&path).map(|pic| (pic.w as f32 / ui.d.device_scale().max(1.0), pic.h as f32 / ui.d.device_scale().max(1.0)))
                }
                _ => None,
            };
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (&self.lines[li], format!("{:?}", info), width.to_bits(), caret, media.map(|(a, b)| (a.to_bits(), b.to_bits()))).hash(&mut h);
            let key = h.finish();
            let sh = match self.cache.get(&key) {
                Some(s) => s.clone(),
                None => {
                    let s = Rc::new(shape(ui, &self.lines[li], info, width, caret, media));
                    self.cache.insert(key, s.clone());
                    s
                }
            };
            lay.push(Placed { y, shape: sh.clone() });
            y += sh.h + 2.0;
        }
        self.lay = lay;
        let content_h = y + rect[3] * 0.4;
        // ---- keep the caret in view after a key moved it
        if std::mem::take(&mut self.reveal) {
            if let Some(pl) = self.lay.get(self.cur.line) {
                let ri = self.row_of(self.cur);
                let (t, b) = match ri {
                    Some(ri) => {
                        let r = &pl.shape.rows[ri];
                        (pl.y + r.y, pl.y + r.y + r.h)
                    }
                    None => (pl.y, pl.y + pl.shape.h),
                };
                widgets::reveal(&mut self.scroll, t - 12.0, b + 24.0, rect[3]);
            }
        }
        let s = widgets::scroll_area(ui, rect, content_h, &mut self.scroll);
        let oy = s.y(0.0);
        self.origin = [left, oy];

        // ---- the pointer
        let hov = s.hit(ui, rect);
        if hov {
            ui.want_cursor(Cursor::Text);
        }
        let local = [ui.mouse[0] - left, ui.mouse[1] - oy];
        if ui.click && hov {
            out.focus = true;
            let mut handled = false;
            let mut tick = None;
            // a press on a box ticks it; on a link or a tag (not on the line being written) follows it; on a file card opens it
            for (li, pl) in self.lay.iter().enumerate() {
                if local[1] < pl.y || local[1] > pl.y + pl.shape.h {
                    continue;
                }
                let info = &self.info[li];
                if let Block::Check(_) = info.block {
                    if let Some(r) = pl.shape.rows.first() {
                        let cx = info.indent as f32 * INDENT + 9.0;
                        let cy = pl.y + r.y + r.h / 2.0;
                        if (local[0] - cx).abs() < 12.0 && (local[1] - cy).abs() < 12.0 {
                            tick = Some(li);
                            handled = true;
                        }
                    }
                }
                if let (Some(m), Block::File(_, p)) = (pl.shape.media, &info.block) {
                    if inside(local, [m[0], pl.y + m[1], m[2], m[3]]) && ui.double {
                        out.open = Some(crate::store::resolve(&self.dir, p).to_string_lossy().into_owned());
                        handled = true;
                    }
                }
                let on_line = focused && li == self.cur.line;
                if !handled && !on_line {
                    for row in &pl.shape.rows {
                        for pc in &row.pieces {
                            let r = [pc.x, pl.y + row.y, pc.w(), row.h];
                            if pc.style & (style::LINK | style::TAG) != 0 && inside(local, r) {
                                let chars: Vec<char> = self.lines[li].chars().collect();
                                let word: String = chars[pc.start..pc.end].iter().collect::<String>().trim().to_string();
                                if pc.style & style::TAG != 0 {
                                    out.tag = Some(word.trim_start_matches('#').to_lowercase());
                                } else if pc.start > 1 && chars[pc.start - 1] == '[' && chars[pc.start - 2] == '[' {
                                    out.note = Some(word);
                                } else if pc.start > 0 && chars[pc.start - 1] == '[' {
                                    let rest: String = chars[pc.end..].iter().collect();
                                    out.open = rest.strip_prefix("](").and_then(|r| r.split(')').next()).map(|u| u.to_string());
                                } else {
                                    out.open = Some(word);
                                }
                                handled = true;
                            }
                        }
                    }
                }
                break;
            }
            if let Some(li) = tick {
                self.toggle_check(li);
            }
            if !handled {
                let p = self.pos_at(local[0], local[1]);
                if ui.double {
                    self.select_word(p);
                } else if ui.mods.shift {
                    if self.anchor.is_none() {
                        self.anchor = Some(self.cur);
                    }
                    self.cur = self.clamp(p);
                } else {
                    self.cur = self.clamp(p);
                    self.anchor = Some(self.cur);
                    self.dragging = true;
                }
                self.goal = None;
                self.moved = Instant::now();
            }
        }
        if self.dragging {
            if ui.held {
                // past the edges the note scrolls under the pointer
                if ui.mouse[1] < rect[1] + 10.0 {
                    self.scroll -= 8.0;
                } else if ui.mouse[1] > rect[1] + rect[3] - 10.0 {
                    self.scroll += 8.0;
                }
                let p = self.pos_at(local[0], local[1]);
                self.cur = self.clamp(p);
            } else {
                self.dragging = false;
                if self.anchor == Some(self.cur) {
                    self.anchor = None;
                }
            }
        }

        // ---- the date at the top
        ui.text_raw(left + width / 2.0, oy + 22.0, stamp, 11.5, false, ink, 0.42, Align::Center);

        // ---- the lines
        let sel = self.selection();
        let (vis0, vis1) = (rect[1] - 40.0, rect[1] + rect[3] + 40.0);
        let mut number_ink: Vec<(f32, f32, String)> = Vec::new();
        for (li, pl) in self.lay.iter().enumerate() {
            let ty = oy + pl.y;
            if ty > vis1 || ty + pl.shape.h < vis0 {
                continue;
            }
            let info = &self.info[li];
            let sh = &pl.shape;
            let chars: Vec<char> = self.lines[li].chars().collect();
            let dim = match info.block {
                Block::Check(true) => 0.42,
                Block::Quote => 0.72,
                _ => 0.92,
            };
            // the block's own marks
            if let Some(r0) = sh.rows.first() {
                let cy = ty + r0.y + r0.h / 2.0;
                let lx = left + info.indent as f32 * INDENT;
                match info.block {
                    Block::Bullet => {
                        let d = if info.indent % 2 == 0 { 6.0 } else { 5.0 };
                        ui.fill([lx + 9.0 - d / 2.0, cy - d / 2.0, d, d], d / 2.0, ink, if info.indent % 2 == 0 { 0.8 } else { 0.45 });
                    }
                    Block::Number(n) => number_ink.push((lx + 20.0, ty + r0.y + r0.h / 2.0 + sh.size * 0.35, format!("{n}."))),
                    Block::Check(done) => {
                        let r = [lx + 9.0 - 9.0, cy - 9.0, 18.0, 18.0];
                        let hot = ui.hit(r);
                        let wash = ui.ease(0x4e07_0000 + li as u64, if hot { 1.0 } else { 0.0 }, 22.0);
                        if done {
                            ui.fill(r, 9.0, accent, 1.0);
                            ui.glyph(lx + 9.0, cy, 12.0, "check", [1.0; 3], 1.0);
                        } else {
                            if wash > 0.01 {
                                ui.fill(r, 9.0, accent, 0.14 * wash);
                            }
                            ui.glyph(lx + 9.0, cy, 21.0, "circle", ink, 0.38 + 0.2 * wash);
                        }
                        if hot {
                            ui.want_cursor(Cursor::Pointer);
                        }
                    }
                    Block::Quote => ui.fill([left + 2.0, ty + sh.rows[0].y + 2.0, 3.0, sh.rows.iter().map(|r| r.h).sum::<f32>() - 4.0], 1.5, accent, 0.75),
                    _ => {}
                }
            }
            if info.block == Block::Code {
                let first = li == 0 || self.info[li - 1].block != Block::Code;
                let last = li + 1 == self.info.len() || self.info[li + 1].block != Block::Code;
                let (t, b) = (if first { 0.0 } else { -2.0 }, if last { 0.0 } else { 2.0 });
                ui.fill([left, ty + t, width, sh.h - t + b], if first || last { 6.0 } else { 0.0 }, ink, 0.06);
            }
            // the selection under the text
            if let Some((a, b)) = sel {
                if a.line <= li && li <= b.line {
                    for row in &sh.rows {
                        let lo = if li == a.line { a.col.max(row.start) } else { row.start };
                        let hi = if li == b.line { b.col.min(row.end) } else { row.end };
                        if hi < lo || (hi == lo && !(li < b.line && row.end == lo)) {
                            continue;
                        }
                        let x0 = self.x_at(&row.pieces, lo, sh.x0);
                        let x1 = if li < b.line && hi == row.end && row.end >= chars.len() { self.x_at(&row.pieces, hi, sh.x0) + 6.0 } else { self.x_at(&row.pieces, hi, sh.x0) };
                        ui.fill([left + x0, ty + row.y, (x1 - x0).max(2.0), row.h], 3.0, accent, if focused { 0.30 } else { 0.16 });
                    }
                    if sh.rows.is_empty() {
                        if let Some(m) = sh.media {
                            ui.fill([left + m[0] - 3.0, ty + m[1] - 3.0, m[2] + 6.0, m[3] + 6.0], 8.0, accent, 0.45);
                        }
                    }
                }
            }
            // the words
            for row in &sh.rows {
                let base = ty + row.y + row.h / 2.0 + sh.size * 0.35;
                // the backgrounds of code and highlighted runs, one shape over all the words of a run
                if info.block != Block::Code {
                    for (flag, pad, radius, colour, alpha) in [(style::CODE, 2.0, 4.0, ink, 0.08), (style::MARK, 1.0, 3.0, [1.0, 0.82, 0.2], 0.45)] {
                        let mut run: Option<(f32, f32)> = None;
                        for pc in row.pieces.iter().chain(std::iter::once(&Piece { x: 0.0, start: 0, end: 0, style: 0, mark: true, xs: vec![0.0] })) {
                            if pc.style & flag != 0 && !pc.mark {
                                let t: String = chars[pc.start..pc.end].iter().collect();
                                let end = pc.x + pc.xs[t.trim_end().chars().count()];
                                run = Some(run.map_or((pc.x, end), |(a, _)| (a, end)));
                            } else if let Some((a, b)) = run.take() {
                                let sz = if flag == style::CODE { sh.size * 0.93 } else { sh.size };
                                ui.fill([left + a - pad, base - sz * 0.96, b - a + 2.0 * pad, sz * 1.3], radius, colour, alpha);
                            }
                        }
                    }
                }
                for (pi, pc) in row.pieces.iter().enumerate() {
                    let t: String = chars[pc.start..pc.end].iter().collect();
                    // a run that goes on in the next word is drawn across the space between them
                    let goes_on = row.pieces.get(pi + 1).is_some_and(|n| !n.mark && !pc.mark && n.style & pc.style & (style::MARK | style::CODE | style::STRIKE | style::LINK) != 0);
                    let bold = sh.bold || pc.style & style::BOLD != 0;
                    let code_in_text = pc.style & style::CODE != 0 && info.block != Block::Code;
                    let size = if code_in_text { sh.size * 0.93 } else { sh.size };
                    let x = left + pc.x;
                    let w = pc.w();
                    let solid_w = if goes_on {
                        w
                    } else {
                        let n = t.trim_end().chars().count();
                        pc.xs[n]
                    };
                    let (c, a) = if pc.mark {
                        (ink, 0.32)
                    } else if pc.style & (style::LINK | style::TAG) != 0 {
                        (accent, 1.0)
                    } else if pc.style & style::ITALIC != 0 {
                        (ink, dim * 0.72)
                    } else {
                        (ink, dim)
                    };
                    ui.text_raw(x, base, &t, size, bold, c, a, Align::Left);
                    if pc.style & style::STRIKE != 0 && !pc.mark {
                        ui.fill([x, base - size * 0.32, solid_w, 1.2], 0.0, ink, a * 0.9);
                    }
                    if pc.style & style::LINK != 0 && !pc.mark {
                        ui.fill([x, base + 2.0, solid_w, 1.0], 0.0, accent, 0.6);
                    }
                    if pc.style & style::ITALIC != 0 && !pc.mark {
                        // (there is no slanted face: a fine line under the words says it)
                        ui.fill([x, base + 2.5, solid_w, 0.8], 0.0, ink, 0.25);
                    }
                }
            }
            // pictures, files, rules
            if let Some(m) = sh.media {
                let r = [left + m[0], ty + m[1], m[2], m[3]];
                match &info.block {
                    Block::Image(p) => {
                        let path = crate::store::resolve(&self.dir, p);
                        match pics.get(&path) {
                            Some(pic) => {
                                ui.fill([r[0] - 1.0, r[1] - 1.0, r[2] + 2.0, r[3] + 2.0], 9.0, ink, 0.08);
                                ui.picture(r, &pic, [0.0, 0.0, pic.w as f32, pic.h as f32], 1.0);
                            }
                            None => {
                                ui.fill(r, 8.0, ink, 0.06);
                                let label = if pics.failed(&path) { "Picture not found" } else { "Loading…" };
                                ui.glyph(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0 - 10.0, 22.0, "image", ink, 0.35);
                                ui.text(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0 + 20.0, label, 12.0, false, ink, 0.45, Align::Center);
                            }
                        }
                    }
                    Block::File(name, p) => {
                        let path = crate::store::resolve(&self.dir, p);
                        let hot = ui.hit(r) && hov;
                        let wash = ui.ease(0x4e08_0000 + li as u64, if hot { 1.0 } else { 0.0 }, 22.0);
                        ui.fill(r, 12.0, ink, 0.06 + 0.04 * wash);
                        ui.fill([r[0] + 10.0, r[1] + 9.0, 36.0, 36.0], 9.0, accent, 0.16);
                        ui.glyph(r[0] + 28.0, r[1] + 27.0, 19.0, file_glyph(name), accent, 0.95);
                        let label = widgets::fit(ui, name, 13.5, true, r[2] - 70.0);
                        ui.text_raw(r[0] + 56.0, r[1] + 23.0, &label, 13.5, true, ink, 0.92, Align::Left);
                        let size = std::fs::metadata(&path).map(|m| human(m.len())).unwrap_or_else(|_| chebrium::i18n::tr("Missing").into_owned());
                        let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
                        let sub = if ext.is_empty() { size } else { format!("{ext} · {size}") };
                        ui.text_raw(r[0] + 56.0, r[1] + 40.0, &sub, 11.5, false, ink, 0.5, Align::Left);
                        if hot {
                            ui.want_cursor(Cursor::Pointer);
                        }
                    }
                    Block::Rule => ui.fill(r, 0.0, ink, 0.14),
                    _ => {}
                }
            }
        }
        for (x, y, t) in number_ink {
            ui.text_raw(x, y, &t, 15.0, false, ink, 0.6, Align::Right);
        }
        // ---- the caret
        if focused && self.selection().is_none() {
            if let Some(pl) = self.lay.get(self.cur.line) {
                if let Some(ri) = self.row_of(self.cur) {
                    let row = &pl.shape.rows[ri];
                    let x = left + self.x_of(self.cur);
                    let h = (pl.shape.size * 1.25).min(row.h);
                    let y = oy + pl.y + row.y + (row.h - h) / 2.0;
                    ui.fill([x - 1.0, y, 2.0, h], 1.0, accent, 1.0);
                }
            }
        }
        s.end(ui);
        out
    }

    fn x_at(&self, pieces: &[Piece], col: usize, x0: f32) -> f32 {
        let mut x = pieces.first().map_or(x0, |p| p.x);
        for pc in pieces {
            if col >= pc.start && col <= pc.end {
                return pc.x + pc.xs[col - pc.start];
            }
            if pc.end <= col {
                x = pc.x + pc.w();
            }
        }
        x
    }
}

pub fn human(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.0} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

fn file_glyph(name: &str) -> &'static str {
    let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" => "file-image",
        "mp3" | "flac" | "ogg" | "wav" | "m4a" | "opus" => "file-music",
        "zip" | "tar" | "gz" | "xz" | "7z" | "rar" => "file-archive",
        "rs" | "py" | "js" | "ts" | "c" | "cpp" | "h" | "json" | "toml" | "sh" | "nix" => "file-code",
        "mp4" | "mkv" | "webm" | "mov" => "film",
        _ => "file-text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(text: &str) -> Editor {
        Editor::new(text, PathBuf::from("/tmp"))
    }

    #[test]
    fn enter_goes_on_with_a_list_and_ends_it_on_an_empty_item() {
        let mut e = ed("- [x] milk");
        e.set_caret(Pos::new(0, 99));
        e.newline();
        assert_eq!(e.lines, vec!["- [x] milk", "- [ ] "]);
        assert_eq!(e.cur, Pos::new(1, 6));
        e.insert("bread");
        e.newline();
        e.newline();
        assert_eq!(e.lines, vec!["- [x] milk", "- [ ] bread", ""]);
        let mut e = ed("1. one");
        e.set_caret(Pos::new(0, 99));
        e.newline();
        assert_eq!(e.lines[1], "2. ");
        // the caret never stands inside the marks
        e.set_caret(Pos::new(1, 0));
        assert_eq!(e.cur, Pos::new(1, 3));
        // and Backspace there takes the number away
        e.backspace(false);
        assert_eq!(e.lines[1], "");
    }

    #[test]
    fn nested_items_go_out_a_level_first() {
        let mut e = ed("- a\n  - b");
        e.set_caret(Pos::new(1, 4));
        e.backspace(false);
        assert_eq!(e.lines[1], "- b");
        e.indent(false);
        assert_eq!(e.lines[1], "  - b");
        e.set_caret(Pos::new(1, 99));
        e.newline();
        assert_eq!(e.lines[2], "  - ");
        e.newline();
        assert_eq!(e.lines[2], "- ");
    }

    #[test]
    fn bold_wraps_the_selection_and_comes_off_again() {
        let mut e = ed("make it bold");
        e.anchor = Some(Pos::new(0, 8));
        e.cur = Pos::new(0, 12);
        e.toggle_inline("**");
        assert_eq!(e.lines[0], "make it **bold**");
        assert_eq!(e.selected_text(), "bold");
        e.toggle_inline("**");
        assert_eq!(e.lines[0], "make it bold");
        // nothing selected: the word under the caret
        e.set_caret(Pos::new(0, 2));
        e.toggle_inline("~~");
        assert_eq!(e.lines[0], "~~make~~ it bold");
        e.undo();
        assert_eq!(e.lines[0], "make it bold");
        e.redo();
        assert_eq!(e.lines[0], "~~make~~ it bold");
    }

    #[test]
    fn blocks_switch_and_switch_back() {
        let mut e = ed("a\nb");
        e.anchor = Some(Pos::new(0, 0));
        e.cur = Pos::new(1, 1);
        e.set_block(Block::Check(false));
        assert_eq!(e.lines, vec!["- [ ] a", "- [ ] b"]);
        e.toggle_check(1);
        assert_eq!(e.lines[1], "- [x] b");
        e.set_block(Block::Number(1));
        assert_eq!(e.lines, vec!["1. a", "2. b"]);
        e.set_block(Block::Number(1));
        assert_eq!(e.lines, vec!["a", "b"]);
        e.set_caret(Pos::new(0, 1));
        e.set_block(Block::Heading(1));
        assert_eq!(e.lines[0], "# a");
        assert_eq!(e.cur, Pos::new(0, 3));
    }

    #[test]
    fn typing_is_undone_a_burst_at_a_time_and_text_round_trips() {
        let mut e = ed("# Title\n\nbody\n");
        assert_eq!(e.lines.len(), 3);
        assert_eq!(e.text(), "# Title\n\nbody\n");
        e.set_caret(Pos::new(2, 4));
        for c in " more".chars() {
            e.insert(&c.to_string());
        }
        e.insert("\npasted\nlines");
        assert_eq!(e.lines[2..], ["body more", "pasted", "lines"]);
        e.undo();
        assert_eq!(e.lines[2..], ["body more"]);
        e.undo();
        e.undo();
        assert_eq!(e.lines[2], "body");
    }

    #[test]
    fn a_picture_line_goes_with_backspace_from_the_line_after() {
        let mut e = ed("text\n![](.attachments/a.png)\nafter");
        e.set_caret(Pos::new(2, 0));
        e.backspace(false);
        assert_eq!(e.lines, vec!["text", "after"]);
        e.set_caret(Pos::new(0, 4));
        e.insert_line("[a.pdf](.attachments/a.pdf)");
        assert_eq!(e.lines, vec!["text", "[a.pdf](.attachments/a.pdf)", "", "after"]);
        assert_eq!(e.cur, Pos::new(2, 0));
    }
}
