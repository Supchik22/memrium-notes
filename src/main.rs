//! Memrium Notes: notes kept as Markdown files, in the look of Apple Notes. Three columns: the folders and tags in a
//! floating glass sidebar, the notes of the chosen place (newest first, by day), and the note itself, written as it
//! reads (see `editor.rs`). Pictures and files go in by pasting, dropping or the paperclip; notes are kept the same on
//! a phone connected with Memrium Link (`sync.rs`).

mod editor;
mod md;
mod pics;
mod store;
mod sync;
#[cfg(test)]
mod tests;

use chebrium::app::{self, App, Config, Decorations, Host, KeyEvent, Keysym, Modifiers, PointerEvt, PointerKind, Waker};
use chebrium::appmenu::{Item, Menu};
use chebrium::draw::Align;
use chebrium::input::{Key, KeyMods};
use chebrium::popmenu::{self, Outcome, PopMenu};
use chebrium::ui::{inside, Cursor, Ui};
use chebrium::widgets::{self, Round};
use chebrium::{chrome, i18n::tr};
use editor::{Editor, KeyDone};
use md::Block;
use pics::Pics;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use store::{Store, TRASH};

const TOP_H: f32 = 52.0;
const SIDE_W: f32 = 214.0;
const HEAD_H: f32 = 30.0;
const NOTE_H: f32 = 66.0;
/// how long after the last key a note is written
const SAVE_AFTER: Duration = Duration::from_millis(700);

/// What the menus and buttons do.
mod cmd {
    pub const NEW_NOTE: u32 = 1;
    pub const NEW_FOLDER: u32 = 2;
    pub const ATTACH: u32 = 3;
    pub const DELETE: u32 = 4;
    pub const SHOW_IN_FILES: u32 = 5;
    pub const UNDO: u32 = 10;
    pub const REDO: u32 = 11;
    pub const CUT: u32 = 12;
    pub const COPY: u32 = 13;
    pub const PASTE: u32 = 14;
    pub const SELECT_ALL: u32 = 15;
    pub const FIND: u32 = 16;
    pub const TITLE: u32 = 20;
    pub const HEADING: u32 = 21;
    pub const SUBHEADING: u32 = 22;
    pub const BODY: u32 = 23;
    pub const BULLETS: u32 = 24;
    pub const NUMBERS: u32 = 25;
    pub const CHECKLIST: u32 = 26;
    pub const QUOTE: u32 = 27;
    pub const BOLD: u32 = 30;
    pub const ITALIC: u32 = 31;
    pub const STRIKE: u32 = 32;
    pub const HIGHLIGHT: u32 = 33;
    pub const CODE: u32 = 34;
    pub const RULE: u32 = 35;
    pub const SIDEBAR: u32 = 40;
    pub const SYNC_NOW: u32 = 41;
    pub const RENAME_FOLDER: u32 = 50;
    pub const DELETE_FOLDER: u32 = 51;
    pub const EMPTY_TRASH: u32 = 52;
    pub const RESTORE: u32 = 53;
    pub const PIN: u32 = 54;
    /// "Move to" a folder: this plus the folder's index (+ 0 = the top level)
    pub const MOVE_TO: u32 = 1000;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    All,
    Folder(String),
    Tag(String),
    Trash,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Focus {
    List,
    Editor,
}

/// A row of the list of notes: a day's header or a note (an index into the store).
#[derive(Clone, Debug, PartialEq)]
enum Row {
    Head(String),
    Note(usize),
}

pub struct Notes {
    pub store: Store,
    pub place: Place,
    pub query: String,
    rows: Vec<Row>,
    /// the notes in `rows`, in order
    pub shown: Vec<usize>,
    pub open: Option<PathBuf>,
    pub ed: Option<Editor>,
    pub focus: Focus,
    pics: Pics,
    list_scroll: f32,
    side_scroll: f32,
    menu: Option<PopMenu>,
    /// what a context menu was opened on
    menu_note: Option<PathBuf>,
    menu_folder: Option<String>,
    pub sidebar: bool,
    /// a folder whose name is being typed
    renaming: Option<String>,
    rename_buf: String,
    start_rename: bool,
    start_search: bool,
    /// a text field (search, a folder's name) has the keyboard
    typing_field: bool,
    syncer: Option<sync::Syncer>,
    chooser: Option<app::Inbox<Vec<PathBuf>>>,
    chooser_out: Option<app::Outbox<Vec<PathBuf>>>,
    waker: Option<Waker>,
    notice: Option<(String, Instant)>,
    was_active: bool,
    /// where things were in the last frame, for the right button
    note_rects: Vec<(PathBuf, [f32; 4])>,
    place_rects: Vec<(Place, [f32; 4])>,
    editor_rect: [f32; 4],
    /// the format menu's button (the menu opens under it)
    format_at: [f32; 2],
}

// ---------------------------------------------------------------------------------------------------------- time

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn local(secs: u64) -> libc::tm {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    tm
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// The local midnight that began the day of `secs`.
fn day_start(secs: u64) -> u64 {
    let tm = local(secs);
    secs - (tm.tm_hour as u64 * 3600 + tm.tm_min as u64 * 60 + tm.tm_sec as u64)
}

/// The group of the list a note changed at `secs` falls in.
fn group_of(secs: u64, now: u64) -> String {
    let today = day_start(now);
    if secs >= today {
        return tr("Today").into_owned();
    }
    if secs + 86_400 >= today {
        return tr("Yesterday").into_owned();
    }
    if secs + 7 * 86_400 >= today {
        return tr("Previous 7 Days").into_owned();
    }
    if secs + 30 * 86_400 >= today {
        return tr("Previous 30 Days").into_owned();
    }
    let (tm, tn) = (local(secs), local(now));
    if tm.tm_year == tn.tm_year {
        tr(MONTHS[tm.tm_mon.clamp(0, 11) as usize]).into_owned()
    } else {
        (tm.tm_year + 1900).to_string()
    }
}

/// When a note changed, short: the time today, "Yesterday", else the date.
fn short_time(secs: u64, now: u64) -> String {
    let tm = local(secs);
    let today = day_start(now);
    if secs >= today {
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    } else if secs + 86_400 >= today {
        tr("Yesterday").into_owned()
    } else {
        format!("{:02}.{:02}.{:02}", tm.tm_mday, tm.tm_mon + 1, (tm.tm_year + 1900) % 100)
    }
}

/// When a note changed, in full, for the top of the note.
fn long_time(secs: u64) -> String {
    let tm = local(secs);
    format!("{} {} {}, {:02}:{:02}", tm.tm_mday, tr(MONTHS[tm.tm_mon.clamp(0, 11) as usize]), tm.tm_year + 1900, tm.tm_hour, tm.tm_min)
}

fn open_external(what: &str) {
    let _ = std::process::Command::new("xdg-open").arg(what).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
}

fn is_picture(p: &Path) -> bool {
    p.extension().is_some_and(|e| matches!(e.to_string_lossy().to_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff"))
}

// ---------------------------------------------------------------------------------------------------------- the app

impl Notes {
    pub fn new(root: PathBuf, with_sync: bool) -> Notes {
        let store = Store::open(root.clone());
        let syncer = with_sync.then(|| sync::Syncer::start(root));
        let mut n = Notes {
            store,
            place: Place::All,
            query: String::new(),
            rows: Vec::new(),
            shown: Vec::new(),
            open: None,
            ed: None,
            focus: Focus::List,
            pics: Pics::new(),
            list_scroll: 0.0,
            side_scroll: 0.0,
            menu: None,
            menu_note: None,
            menu_folder: None,
            sidebar: true,
            renaming: None,
            rename_buf: String::new(),
            start_rename: false,
            start_search: false,
            typing_field: false,
            syncer,
            chooser: None,
            chooser_out: None,
            waker: None,
            notice: None,
            was_active: true,
            note_rects: Vec::new(),
            place_rects: Vec::new(),
            editor_rect: [0.0; 4],
            format_at: [0.0; 2],
        };
        n.refilter();
        if let Some(&i) = n.shown.first() {
            let p = n.store.notes[i].path.clone();
            n.open_note(&p);
        }
        n
    }

    fn say(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
    }

    /// Work out which notes the list shows, in which groups.
    pub fn refilter(&mut self) {
        let now = now_secs();
        let q = self.query.trim().to_string();
        self.shown = (0..self.store.notes.len())
            .filter(|&i| {
                let n = &self.store.notes[i];
                let here = if !q.is_empty() {
                    n.folder != TRASH
                } else {
                    match &self.place {
                        Place::All => n.folder != TRASH,
                        Place::Folder(f) => &n.folder == f,
                        Place::Trash => n.folder == TRASH,
                        Place::Tag(t) => n.folder != TRASH && n.tags.iter().any(|x| x == t || x.starts_with(&format!("{t}/"))),
                    }
                };
                here && (q.is_empty() || Store::matches(n, &q))
            })
            .collect();
        self.rows.clear();
        let mut last = String::new();
        // pinned notes first, under a header of their own, then the rest by the day
        let mut order: Vec<usize> = self.shown.iter().copied().filter(|&i| self.store.notes[i].pinned).collect();
        let pinned = order.len();
        order.extend(self.shown.iter().copied().filter(|&i| !self.store.notes[i].pinned));
        self.shown = order;
        for (k, &i) in self.shown.iter().enumerate() {
            if k == 0 && pinned > 0 {
                self.rows.push(Row::Head(tr("Pinned").into_owned()));
                last = tr("Pinned").into_owned();
            }
            let g = if k < pinned { tr("Pinned").into_owned() } else { group_of(self.store.notes[i].modified, now) };
            if g != last {
                self.rows.push(Row::Head(g.clone()));
                last = g;
            }
            self.rows.push(Row::Note(i));
        }
    }

    fn open_index(&self) -> Option<usize> {
        let p = self.open.as_ref()?;
        self.store.notes.iter().position(|n| &n.path == p)
    }

    /// Show a note in the editor (writing the one open before).
    pub fn open_note(&mut self, path: &Path) {
        if self.open.as_deref() == Some(path) {
            return;
        }
        self.close_note();
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        self.ed = Some(Editor::new(&text, dir));
        self.open = Some(path.to_path_buf());
    }

    /// Write the open note if it changed; a note left empty is not kept.
    pub fn close_note(&mut self) {
        self.save_now();
        if let (Some(ed), Some(p)) = (&self.ed, &self.open) {
            if ed.lines.iter().all(|l| md::plain_text(l).trim().is_empty() && !matches!(md::line(l).block, Block::Image(_) | Block::File(..))) {
                let _ = std::fs::remove_file(p);
                self.store.reload();
                self.refilter();
            }
        }
        self.ed = None;
        self.open = None;
    }

    pub fn save_now(&mut self) {
        let (Some(ed), Some(path)) = (&mut self.ed, &self.open) else { return };
        if !ed.dirty {
            return;
        }
        match self.store.save(path, &ed.text()) {
            Ok(p) => {
                ed.dirty = false;
                self.open = Some(p);
                self.refilter();
                if let Some(s) = &self.syncer {
                    s.kick(false);
                }
            }
            Err(e) => self.say(format!("{}: {e}", tr("Could not save the note"))),
        }
    }

    pub fn new_note(&mut self) {
        let folder = match &self.place {
            Place::Folder(f) => f.clone(),
            _ => String::new(),
        };
        self.close_note();
        if self.place == Place::Trash || matches!(self.place, Place::Tag(_)) {
            self.place = Place::All;
        }
        self.query.clear();
        match self.store.create(&folder) {
            Ok(p) => {
                // a note made from a tag's page carries the tag
                self.refilter();
                self.open_note(&p);
                if let Some(ed) = &mut self.ed {
                    ed.set_caret(editor::Pos::new(0, 2));
                }
                self.focus = Focus::Editor;
                self.list_scroll = 0.0;
            }
            Err(e) => self.say(format!("{}: {e}", tr("Could not make a note"))),
        }
    }

    pub fn new_folder(&mut self) {
        match self.store.create_folder(&tr("New Folder")) {
            Ok(name) => {
                self.renaming = Some(name.clone());
                self.rename_buf = name;
                self.start_rename = true;
                self.sidebar = true;
            }
            Err(e) => self.say(format!("{}: {e}", tr("Could not make a folder"))),
        }
    }

    pub fn delete_note(&mut self, path: &Path) {
        let was_open = self.open.as_deref() == Some(path);
        // the note after it (or before it) is shown next
        let pos = self.shown.iter().position(|&i| self.store.notes[i].path == path);
        if was_open {
            self.save_now();
            self.ed = None;
            self.open = None;
        }
        match self.store.delete(path) {
            Ok(_) => {
                self.refilter();
                if was_open {
                    if let Some(i) = pos.and_then(|p| self.shown.get(p.min(self.shown.len().saturating_sub(1)))) {
                        let p = self.store.notes[*i].path.clone();
                        self.open_note(&p);
                    }
                }
                if let Some(s) = &self.syncer {
                    s.kick(false);
                }
            }
            Err(e) => self.say(format!("{}: {e}", tr("Could not delete the note"))),
        }
    }

    pub fn move_note(&mut self, path: &Path, folder: &str) {
        if self.open.as_deref() == Some(path) {
            self.save_now();
        }
        let was_open = self.open.as_deref() == Some(path);
        match self.store.move_note(path, folder) {
            Ok(to) => {
                if was_open {
                    self.ed = None;
                    self.open = None;
                    self.open_note(&to);
                }
                self.refilter();
            }
            Err(e) => self.say(format!("{}: {e}", tr("Could not move the note"))),
        }
    }

    pub fn go(&mut self, place: Place) {
        self.place = place;
        self.query.clear();
        self.list_scroll = 0.0;
        self.refilter();
        // the first note of the place opens, as in Apple Notes
        if !self.open_index().is_some_and(|i| self.shown.contains(&i)) {
            if let Some(&i) = self.shown.first() {
                let p = self.store.notes[i].path.clone();
                self.open_note(&p);
            } else {
                self.close_note();
            }
        }
        self.focus = Focus::List;
    }

    /// Put files into the open note (a new note when none is open), pictures as pictures.
    pub fn attach(&mut self, files: &[PathBuf]) {
        if self.ed.is_none() {
            self.new_note();
        }
        let Some(open) = self.open.clone() else { return };
        let folder = self.store.notes.iter().find(|n| n.path == open).map(|n| n.folder.clone()).unwrap_or_default();
        for f in files.iter().filter(|f| f.is_file()) {
            match self.store.attach(&folder, f) {
                Ok(rel) => {
                    let name = f.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned()).replace(['[', ']'], "");
                    let line = if is_picture(f) { format!("![{}]({})", name, store::link_path(&rel)) } else { format!("[{}]({})", name, store::link_path(&rel)) };
                    if let Some(ed) = &mut self.ed {
                        ed.insert_line(&line);
                    }
                }
                Err(e) => self.say(format!("{}: {e}", tr("Could not attach the file"))),
            }
        }
        self.focus = Focus::Editor;
    }

    /// Ask for files in the desktop's file dialog (on a thread: the window keeps drawing).
    fn choose_files(&mut self) {
        let (out, inbox) = app::channel();
        if let Some(w) = &self.waker {
            inbox.connect(w.clone());
        }
        self.chooser = Some(inbox);
        self.chooser_out = Some(out.clone());
        std::thread::spawn(move || {
            let files = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("memrium_files"))).filter(|p| p.exists()).unwrap_or_else(|| "memrium_files".into());
            let got = std::process::Command::new(files).args(["--choose", "open", "--multiple", "--title", "Attach Files"]).stdin(std::process::Stdio::null()).output();
            let paths: Vec<PathBuf> = got
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                .and_then(|t| t.lines().rev().find(|l| l.starts_with('{')).and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok()))
                .and_then(|j| j["paths"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(PathBuf::from)).collect()))
                .unwrap_or_default();
            out.send(paths);
        });
    }

    /// Ctrl+V: a picture or files on the clipboard go in as attachments, text as text.
    fn paste(&mut self, host: &mut Host) {
        let types = std::process::Command::new("timeout").args(["1", "wl-paste", "--list-types"]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let types: Vec<&str> = types.lines().collect();
        if types.contains(&"text/uri-list") {
            let list = std::process::Command::new("timeout").args(["2", "wl-paste", "-n", "-t", "text/uri-list"]).stdin(std::process::Stdio::null()).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            let files: Vec<PathBuf> = list.lines().filter_map(|l| l.trim().strip_prefix("file://")).map(|p| store::resolve(Path::new("/"), p)).filter(|p| p.is_file()).collect();
            if !files.is_empty() {
                self.attach(&files);
                return;
            }
        }
        let picture = types.iter().find(|t| t.starts_with("image/")).filter(|_| !types.iter().any(|t| t.starts_with("text/plain")));
        if let Some(mime) = picture {
            let ext = match *mime {
                "image/jpeg" => "jpg",
                "image/webp" => "webp",
                "image/gif" => "gif",
                _ => "png",
            };
            if self.ed.is_none() {
                self.new_note();
            }
            let Some(open) = self.open.clone() else { return };
            let folder = self.store.notes.iter().find(|n| n.path == open).map(|n| n.folder.clone()).unwrap_or_default();
            let stamp = { let t = local(now_secs()); format!("Pasted {:04}-{:02}-{:02} {:02}.{:02}.{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec) };
            match self.store.attach_new(&folder, &stamp, ext) {
                Ok((abs, rel)) => {
                    let ok = std::fs::File::create(&abs).ok().and_then(|f| std::process::Command::new("timeout").args(["4", "wl-paste", "-n", "-t", mime]).stdin(std::process::Stdio::null()).stdout(f).status().ok()).is_some_and(|s| s.success());
                    if ok && std::fs::metadata(&abs).is_ok_and(|m| m.len() > 0) {
                        if let Some(ed) = &mut self.ed {
                            ed.insert_line(&format!("![]({})", store::link_path(&rel)));
                        }
                    } else {
                        let _ = std::fs::remove_file(&abs);
                        self.say(tr("The clipboard gave nothing"));
                    }
                }
                Err(e) => self.say(format!("{}: {e}", tr("Could not attach the file"))),
            }
            return;
        }
        host.paste = true;
    }

    fn format(&mut self, id: u32) {
        let Some(ed) = &mut self.ed else { return };
        match id {
            cmd::TITLE => ed.set_block(Block::Heading(1)),
            cmd::HEADING => ed.set_block(Block::Heading(2)),
            cmd::SUBHEADING => ed.set_block(Block::Heading(3)),
            cmd::BODY => ed.set_block(Block::Plain),
            cmd::BULLETS => ed.set_block(Block::Bullet),
            cmd::NUMBERS => ed.set_block(Block::Number(1)),
            cmd::CHECKLIST => ed.set_block(Block::Check(false)),
            cmd::QUOTE => ed.set_block(Block::Quote),
            cmd::BOLD => ed.toggle_inline("**"),
            cmd::ITALIC => ed.toggle_inline("*"),
            cmd::STRIKE => ed.toggle_inline("~~"),
            cmd::HIGHLIGHT => ed.toggle_inline("=="),
            cmd::CODE => ed.toggle_inline("`"),
            cmd::RULE => ed.insert_line("---"),
            _ => return,
        }
        self.focus = Focus::Editor;
    }

    fn format_items(&self) -> Vec<Item> {
        let block = self.ed.as_ref().map(|e| e.info(e.cur.line).block.clone());
        let is = |b: Block| block.as_ref() == Some(&b);
        let isk = |f: fn(&Block) -> bool| block.as_ref().is_some_and(f);
        vec![
            Item::new(cmd::TITLE, "Title").key("Ctrl+1").checked(is(Block::Heading(1))),
            Item::new(cmd::HEADING, "Heading").key("Ctrl+2").checked(is(Block::Heading(2))),
            Item::new(cmd::SUBHEADING, "Subheading").key("Ctrl+3").checked(is(Block::Heading(3))),
            Item::new(cmd::BODY, "Body").key("Ctrl+0").checked(is(Block::Plain)),
            Item::sep(),
            Item::new(cmd::BULLETS, "Bulleted List").icon("list").checked(is(Block::Bullet)),
            Item::new(cmd::NUMBERS, "Numbered List").checked(isk(|b| matches!(b, Block::Number(_)))),
            Item::new(cmd::CHECKLIST, "Checklist").icon("circle-check").key("Ctrl+Shift+L").checked(isk(|b| matches!(b, Block::Check(_)))),
            Item::new(cmd::QUOTE, "Quote").checked(is(Block::Quote)),
            Item::sep(),
            Item::new(cmd::BOLD, "Bold").key("Ctrl+B"),
            Item::new(cmd::ITALIC, "Italic").key("Ctrl+I"),
            Item::new(cmd::STRIKE, "Strikethrough").key("Ctrl+Shift+X"),
            Item::new(cmd::HIGHLIGHT, "Highlight").icon("highlighter").key("Ctrl+Shift+H"),
            Item::new(cmd::CODE, "Code").icon("code"),
            Item::new(cmd::RULE, "Divider"),
        ]
    }

    pub fn command(&mut self, id: u32, host: &mut Host) {
        match id {
            cmd::NEW_NOTE => self.new_note(),
            cmd::NEW_FOLDER => self.new_folder(),
            cmd::ATTACH => self.choose_files(),
            cmd::DELETE => {
                if let Some(p) = self.menu_note.take().or_else(|| self.open.clone()) {
                    self.delete_note(&p);
                }
            }
            cmd::PIN => {
                if let Some(p) = self.menu_note.take().or_else(|| self.open.clone()) {
                    self.store.toggle_pin(&p);
                    self.refilter();
                }
            }
            cmd::SHOW_IN_FILES => {
                if let Some(p) = self.menu_note.take().or_else(|| self.open.clone()) {
                    let files = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("memrium_files"))).filter(|p| p.exists()).unwrap_or_else(|| "memrium_files".into());
                    let _ = std::process::Command::new(files).arg(&p).spawn();
                }
            }
            cmd::RESTORE => {
                if let Some(p) = self.menu_note.take() {
                    self.move_note(&p, "");
                }
            }
            cmd::UNDO => {
                if let Some(e) = &mut self.ed {
                    e.undo();
                }
            }
            cmd::REDO => {
                if let Some(e) = &mut self.ed {
                    e.redo();
                }
            }
            cmd::CUT | cmd::COPY => {
                if let Some(e) = &mut self.ed {
                    let t = e.selected_text();
                    if !t.is_empty() {
                        host.copy = Some(t);
                        if id == cmd::CUT {
                            e.backspace(false);
                        }
                    }
                }
            }
            cmd::PASTE => {
                self.focus = Focus::Editor;
                self.paste(host);
            }
            cmd::SELECT_ALL => {
                if let Some(e) = &mut self.ed {
                    e.select_all();
                    self.focus = Focus::Editor;
                }
            }
            cmd::FIND => self.start_search = true,
            cmd::SIDEBAR => self.sidebar = !self.sidebar,
            cmd::SYNC_NOW => {
                self.save_now();
                if let Some(s) = &self.syncer {
                    s.kick(true);
                }
            }
            cmd::RENAME_FOLDER => {
                if let Some(f) = self.menu_folder.take() {
                    self.rename_buf = f.clone();
                    self.renaming = Some(f);
                    self.start_rename = true;
                }
            }
            cmd::DELETE_FOLDER => {
                if let Some(f) = self.menu_folder.take() {
                    if self.open.as_ref().is_some_and(|p| p.parent() == Some(&self.store.root.join(&f))) {
                        self.close_note();
                    }
                    match self.store.delete_folder(&f) {
                        Ok(()) => self.go(Place::All),
                        Err(e) => self.say(format!("{}: {e}", tr("Could not delete the folder"))),
                    }
                }
            }
            cmd::EMPTY_TRASH => {
                if self.open.as_ref().is_some_and(|p| p.starts_with(self.store.root.join(TRASH))) {
                    self.ed = None;
                    self.open = None;
                }
                match self.store.empty_trash() {
                    Ok(()) => self.go(Place::All),
                    Err(e) => self.say(format!("{e}")),
                }
            }
            id if id >= cmd::MOVE_TO => {
                let k = (id - cmd::MOVE_TO) as usize;
                let folder = if k == 0 { String::new() } else { self.store.folders.get(k - 1).cloned().unwrap_or_default() };
                if let Some(p) = self.menu_note.take().or_else(|| self.open.clone()) {
                    self.move_note(&p, &folder);
                }
            }
            id => self.format(id),
        }
        host.redraw = true;
    }

    fn move_items(&self, path: &Path) -> Vec<Item> {
        let here = self.store.notes.iter().find(|n| n.path == path).map(|n| n.folder.clone()).unwrap_or_default();
        let mut v = vec![Item::new(cmd::MOVE_TO, tr("Notes")).icon("sticky-note").enabled(!here.is_empty())];
        for (i, f) in self.store.folders.iter().enumerate() {
            v.push(Item::new(cmd::MOVE_TO + 1 + i as u32, f.clone()).icon("folder").enabled(&here != f));
        }
        v
    }

    fn context_menu(&mut self, at: [f32; 2]) {
        self.menu_note = None;
        self.menu_folder = None;
        if let Some((p, _)) = self.note_rects.iter().find(|(_, r)| inside(at, *r)).cloned() {
            self.open_note(&p);
            let trash = p.starts_with(self.store.root.join(TRASH));
            let items = if trash {
                vec![Item::new(cmd::RESTORE, "Restore").icon("undo-2"), Item::sep(), Item::new(cmd::DELETE, "Delete Forever").icon("trash-2").danger()]
            } else {
                vec![Item::new(cmd::PIN, if self.store.is_pinned(&p) { "Unpin Note" } else { "Pin Note" }).icon("pin"), Item::parent("Move to", self.move_items(&p)), Item::new(cmd::SHOW_IN_FILES, "Show in Files").icon("folder-open"), Item::sep(), Item::new(cmd::DELETE, "Delete").icon("trash-2").danger()]
            };
            self.menu_note = Some(p);
            self.menu = Some(PopMenu::new(at, items));
            return;
        }
        if let Some((place, _)) = self.place_rects.iter().find(|(_, r)| inside(at, *r)).cloned() {
            let items = match &place {
                Place::Folder(f) => {
                    self.menu_folder = Some(f.clone());
                    vec![Item::new(cmd::RENAME_FOLDER, "Rename Folder").icon("pencil"), Item::sep(), Item::new(cmd::DELETE_FOLDER, "Delete Folder").icon("trash-2").danger()]
                }
                Place::Trash => vec![Item::new(cmd::EMPTY_TRASH, "Empty Recently Deleted").icon("trash-2").danger()],
                _ => vec![Item::new(cmd::NEW_FOLDER, "New Folder").icon("folder-plus")],
            };
            self.menu = Some(PopMenu::new(at, items));
            return;
        }
        if inside(at, self.editor_rect) && self.ed.is_some() {
            self.focus = Focus::Editor;
            let has_sel = self.ed.as_ref().is_some_and(|e| e.selection().is_some());
            let mut items = vec![
                Item::new(cmd::CUT, "Cut").icon("scissors").key("Ctrl+X").enabled(has_sel),
                Item::new(cmd::COPY, "Copy").icon("copy").key("Ctrl+C").enabled(has_sel),
                Item::new(cmd::PASTE, "Paste").icon("clipboard-paste").key("Ctrl+V"),
                Item::sep(),
            ];
            items.push(Item::parent("Format", self.format_items()));
            items.push(Item::new(cmd::ATTACH, "Attach File…").icon("file-plus"));
            self.menu = Some(PopMenu::new(at, items));
        }
    }

    // ------------------------------------------------------------------------------------------------ drawing

    fn draw_sidebar(&mut self, ui: &mut Ui<'_>, h: f32, host: &mut Host) -> bool {
        let (ink, accent, dark) = (ui.ink, ui.accent, ui.dark);
        let paper = if ink[0] > 0.5 { [0.0; 3] } else { [1.0; 3] };
        let panel = [8.0, 8.0, SIDE_W - 16.0, h - 16.0];
        ui.fill(panel, 18.0, paper, if dark { 0.06 } else { 0.42 });
        ui.fill([panel[0] + 14.0, panel[1], panel[2] - 28.0, 1.0], 0.0, [1.0; 3], if dark { 0.05 } else { 0.5 });
        let mut used = ui.hit(panel) && ui.mouse[1] < TOP_H;
        // the places: (place, icon, name, count)
        let live = self.store.notes.iter().filter(|n| n.folder != TRASH).count();
        let mut places: Vec<(Place, &str, String, usize)> = vec![(Place::All, "sticky-note", tr("All Notes").into_owned(), live)];
        for f in &self.store.folders {
            let c = self.store.notes.iter().filter(|n| &n.folder == f).count();
            places.push((Place::Folder(f.clone()), "folder", f.clone(), c));
        }
        let trash = self.store.notes.iter().filter(|n| n.folder == TRASH).count();
        if trash > 0 {
            places.push((Place::Trash, "trash-2", tr("Recently Deleted").into_owned(), trash));
        }
        let tags = self.store.tags();
        // what lies at the bottom: the phone, then New Folder
        let phone = self.syncer.as_ref().map(|s| s.status()).filter(|st| !st.devices.is_empty() || st.last.is_some());
        let bottom = h - 16.0 - 40.0 - if phone.is_some() { 48.0 } else { 0.0 };
        let list = [panel[0], 48.0, panel[2], bottom - 48.0];
        // the rows' heights, for the scrolling
        let row_h = 32.0;
        let tag_rows = {
            let mut x = 0.0;
            let mut rows = if tags.is_empty() { 0 } else { 1 };
            for (t, _) in &tags {
                let w = ui.measure_raw(&format!("#{t}"), 12.0, false) + 18.0;
                if x + w > panel[2] - 24.0 && x > 0.0 {
                    rows += 1;
                    x = 0.0;
                }
                x += w + 6.0;
            }
            rows
        };
        let content = 10.0 + places.len() as f32 * row_h + if tags.is_empty() { 0.0 } else { 34.0 + tag_rows as f32 * 30.0 } + 10.0;
        let s = widgets::scroll_area(ui, list, content, &mut self.side_scroll).fence(ui);
        self.place_rects.clear();
        let mut y = 8.0;
        let mut go = None;
        // one highlight glides to the place shown
        let sel_i = places.iter().position(|(p, ..)| *p == self.place && self.query.is_empty());
        if let Some(i) = sel_i {
            let ty = s.y(y + i as f32 * row_h);
            let gy = ui.ease(0x5ade_0001, ty, 26.0);
            ui.fill([panel[0] + 8.0, gy, panel[2] - 16.0, row_h - 2.0], 10.0, ink, 0.09);
        }
        for (i, (place, icon, name, count)) in places.iter().enumerate() {
            let r = [panel[0] + 8.0, s.y(y), panel[2] - 16.0, row_h - 2.0];
            self.place_rects.push((place.clone(), r));
            let hov = s.hit(ui, r);
            let wash = ui.ease(0x5ade_0100 + i as u64, if hov { 1.0 } else { 0.0 }, 22.0);
            if Some(i) != sel_i {
                ui.fill(r, 10.0, ink, 0.06 * wash);
            }
            let cy = r[1] + r[3] / 2.0;
            ui.glyph(r[0] + 16.0, cy, 16.0, icon, accent, 0.95);
            let renaming = matches!(place, Place::Folder(f) if self.renaming.as_ref() == Some(f));
            if renaming {
                let fr = [r[0] + 28.0, r[1] + 3.0, r[2] - 32.0, r[3] - 6.0];
                if std::mem::take(&mut self.start_rename) {
                    ui.begin_edit("folder-name", &self.rename_buf);
                }
                let mut buf = self.rename_buf.clone();
                let done = ui.text_field(fr, "folder-name", &mut buf);
                if done {
                    let old = self.renaming.take().unwrap_or_default();
                    match self.store.rename_folder(&old, &buf) {
                        Ok(new) => {
                            if self.place == Place::Folder(old.clone()) {
                                self.place = Place::Folder(new);
                            }
                            if let Some(p) = &self.open {
                                if p.parent() == Some(&self.store.root.join(&old)) {
                                    let name = p.file_name().unwrap().to_owned();
                                    let np = self.store.dir_of(match &self.place {
                                        Place::Folder(f) => f,
                                        _ => "",
                                    }).join(name);
                                    if np.exists() {
                                        self.open = Some(np.clone());
                                        if let Some(e) = &mut self.ed {
                                            e.dir = np.parent().unwrap().to_path_buf();
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => self.say(format!("{e}")),
                    }
                    self.refilter();
                } else if !ui.edit_text("folder-name").is_some() && !self.start_rename {
                    // Esc or a click elsewhere with no change
                    self.renaming = None;
                }
                if let Some(t) = ui.edit_text("folder-name") {
                    self.rename_buf = t.to_string();
                }
            } else {
                let label = widgets::fit(ui, name, 13.5, false, r[2] - 70.0);
                ui.text_raw(r[0] + 32.0, cy + 4.7, &label, 13.5, false, ink, 0.92, Align::Left);
                ui.text_raw(r[0] + r[2] - 10.0, cy + 4.3, &count.to_string(), 12.0, false, ink, 0.42, Align::Right);
                if hov && ui.click {
                    go = Some(place.clone());
                }
                if hov {
                    ui.want_cursor(Cursor::Pointer);
                }
            }
            y += row_h;
        }
        if !tags.is_empty() {
            y += 14.0;
            ui.text(panel[0] + 18.0, s.y(y + 6.0), "TAGS", 10.0, true, ink, 0.42, Align::Left);
            y += 20.0;
            let mut x = 0.0;
            for (i, (t, _)) in tags.iter().enumerate() {
                let label = format!("#{t}");
                let w = ui.measure_raw(&label, 12.0, false) + 18.0;
                if x + w > panel[2] - 24.0 && x > 0.0 {
                    x = 0.0;
                    y += 30.0;
                }
                let r = [panel[0] + 12.0 + x, s.y(y), w, 24.0];
                let on = self.place == Place::Tag(t.clone()) && self.query.is_empty();
                let hov = s.hit(ui, r);
                let wash = ui.ease(0x5ade_0400 + i as u64, if hov { 1.0 } else { 0.0 }, 22.0);
                ui.fill(r, 12.0, if on { accent } else { ink }, if on { 0.85 } else { 0.07 + 0.05 * wash });
                ui.text_raw(r[0] + w / 2.0, r[1] + 16.5, &label, 12.0, false, if on { [1.0; 3] } else { ink }, if on { 1.0 } else { 0.8 }, Align::Center);
                self.place_rects.push((Place::Tag(t.clone()), r));
                if hov && ui.click {
                    go = Some(Place::Tag(t.clone()));
                }
                if hov {
                    ui.want_cursor(Cursor::Pointer);
                }
                x += w + 6.0;
            }
        }
        s.end(ui);
        // ---- the phone
        if let Some(st) = phone {
            let r = [panel[0] + 8.0, bottom, panel[2] - 16.0, 42.0];
            let hov = ui.hit(r);
            let wash = ui.ease(0x5ade_0700, if hov { 1.0 } else { 0.0 }, 22.0);
            ui.fill(r, 10.0, ink, 0.05 + 0.05 * wash);
            ui.glyph(r[0] + 18.0, r[1] + 21.0, 17.0, "smartphone", accent, 0.95);
            let name = st.devices.first().cloned().or_else(|| st.last.as_ref().map(|l| l.device.clone())).unwrap_or_default();
            let name = widgets::fit(ui, &name, 12.5, true, r[2] - 64.0);
            ui.text_raw(r[0] + 36.0, r[1] + 18.0, &name, 12.5, true, ink, 0.92, Align::Left);
            let (line, bad) = if st.busy {
                (tr("Syncing…").into_owned(), false)
            } else if st.devices.is_empty() {
                (tr("Not connected").into_owned(), false)
            } else {
                match &st.last {
                    Some(r) if r.error.is_some() => (tr(r.error.as_deref().unwrap_or("")).into_owned(), true),
                    Some(r) => (format!("{} {}", tr("Synced"), short_time(r.when, now_secs())), false),
                    None => (tr("Waiting to sync").into_owned(), false),
                }
            };
            let line = widgets::fit(ui, &line, 11.0, false, r[2] - 64.0);
            ui.text_raw(r[0] + 36.0, r[1] + 33.0, &line, 11.0, false, if bad { [0.9, 0.35, 0.3] } else { ink }, if bad { 1.0 } else { 0.5 }, Align::Left);
            let spin = st.busy;
            if spin {
                host.redraw = true;
            }
            let ok = !st.devices.is_empty() && !st.busy;
            ui.glyph(r[0] + r[2] - 16.0, r[1] + 21.0, 14.0, "refresh-cw", ink, if ok { 0.35 + 0.4 * wash } else { 0.15 });
            if hov && ok {
                ui.want_cursor(Cursor::Pointer);
                if ui.click {
                    self.command(cmd::SYNC_NOW, host);
                }
            }
        }
        // ---- New Folder
        let r = [panel[0] + 8.0, h - 16.0 - 38.0, panel[2] - 16.0, 32.0];
        let hov = ui.hit(r);
        let wash = ui.ease(0x5ade_0800, if hov { 1.0 } else { 0.0 }, 22.0);
        ui.fill(r, 10.0, ink, 0.06 * wash);
        ui.glyph(r[0] + 16.0, r[1] + 16.0, 16.0, "folder-plus", ink, 0.6 + 0.3 * wash);
        ui.text(r[0] + 32.0, r[1] + 20.5, "New Folder", 13.0, false, ink, 0.6 + 0.3 * wash, Align::Left);
        if hov {
            ui.want_cursor(Cursor::Pointer);
            if ui.click {
                self.new_folder();
                used = true;
            }
        }
        if let Some(p) = go {
            self.go(p);
            used = true;
        }
        used
    }

    fn place_name(&self) -> String {
        if !self.query.trim().is_empty() {
            return tr("Search").into_owned();
        }
        match &self.place {
            Place::All => tr("All Notes").into_owned(),
            Place::Folder(f) => f.clone(),
            Place::Tag(t) => format!("#{t}"),
            Place::Trash => tr("Recently Deleted").into_owned(),
        }
    }

    fn draw_list(&mut self, ui: &mut Ui<'_>, r: [f32; 4], host: &mut Host) -> bool {
        let (ink, accent) = (ui.ink, ui.accent);
        let mut used = false;
        // ---- the header: the sidebar's switch, the place and how many notes, a new note
        let left_room = if self.sidebar { 0.0 } else { chrome::button_room(host)[0] };
        let mut x = r[0] + 12.0 + left_room;
        if widgets::round_button(ui, x + 15.0, TOP_H / 2.0, "panel-left", Round::ink(30.0).glyph(16.0).on(false)) {
            self.sidebar = !self.sidebar;
            used = true;
        }
        used |= ui.hit([x, 10.0, 30.0, 32.0]);
        x += 38.0;
        let compose_x = r[0] + r[2] - 26.0;
        let name = self.place_name();
        let name = widgets::fit(ui, &name, 15.0, true, compose_x - 20.0 - x);
        ui.text_raw(x, 25.0, &name, 15.0, true, ink, 0.95, Align::Left);
        let n = self.shown.len();
        let count = if n == 1 { tr("1 note").into_owned() } else { format!("{n} {}", tr("notes")) };
        ui.text_raw(x, 40.0, &count, 11.0, false, ink, 0.5, Align::Left);
        let can_new = self.place != Place::Trash;
        if widgets::round_button(ui, compose_x, TOP_H / 2.0, "notebook-pen", Round::ink(32.0).glyph(17.0).enabled(can_new)) {
            self.new_note();
            used = true;
        }
        used |= ui.hit([compose_x - 16.0, 10.0, 32.0, 32.0]);
        // ---- the notes
        let area = [r[0], TOP_H, r[2], r[3] - TOP_H];
        let heights: Vec<f32> = self.rows.iter().map(|row| if matches!(row, Row::Head(_)) { HEAD_H } else { NOTE_H }).collect();
        let total: f32 = heights.iter().sum::<f32>() + 12.0;
        let s = widgets::scroll_area(ui, area, total, &mut self.list_scroll).fence(ui);
        self.note_rects.clear();
        let open = self.open_index();
        let now = now_secs();
        let mut y = 0.0;
        let mut pick = None;
        let rows = self.rows.clone();
        for (k, row) in rows.iter().enumerate() {
            let h = heights[k];
            let sy = s.y(y);
            y += h;
            if sy > area[1] + area[3] || sy + h < area[1] {
                if let Row::Note(i) = row {
                    self.note_rects.push((self.store.notes[*i].path.clone(), [r[0] + 10.0, sy, r[2] - 20.0, h - 2.0]));
                }
                continue;
            }
            match row {
                Row::Head(t) => {
                    ui.text_raw(r[0] + 22.0, sy + 21.0, t, 12.5, true, ink, 0.55, Align::Left);
                }
                Row::Note(i) => {
                    let i = *i;
                    let rr = [r[0] + 10.0, sy, r[2] - 20.0 - widgets::BAR_ZONE * 0.5, h - 2.0];
                    let hov = s.hit(ui, rr);
                    let selected = open == Some(i);
                    let wash = ui.ease(0x11_0000 + i as u64, if hov { 1.0 } else { 0.0 }, 22.0);
                    if selected {
                        if self.focus == Focus::List {
                            ui.fill(rr, 11.0, accent, 0.28);
                        } else {
                            ui.fill(rr, 11.0, ink, 0.09);
                        }
                    } else if wash > 0.01 {
                        ui.fill(rr, 11.0, ink, 0.05 * wash);
                    }
                    let note = &self.store.notes[i];
                    let (title, preview, modified, image, path) = (note.title.clone(), note.preview.clone(), note.modified, note.image.clone(), note.path.clone());
                    let thumb = image.as_ref().and_then(|p| self.pics.get(p));
                    let text_w = rr[2] - 26.0 - if thumb.is_some() { 52.0 } else { 0.0 };
                    let t = widgets::fit(ui, &title, 14.0, true, text_w);
                    ui.text_raw(rr[0] + 13.0, rr[1] + 25.0, &t, 14.0, true, ink, 0.95, Align::Left);
                    let when = short_time(modified, now);
                    let ww = ui.measure_raw(&when, 12.0, false);
                    ui.text_raw(rr[0] + 13.0, rr[1] + 45.0, &when, 12.0, false, ink, 0.75, Align::Left);
                    let pv = if preview.is_empty() { tr("No additional text").into_owned() } else { preview };
                    let pv = widgets::fit(ui, &pv, 12.0, false, (text_w - ww - 10.0).max(10.0));
                    ui.text_raw(rr[0] + 13.0 + ww + 8.0, rr[1] + 45.0, &pv, 12.0, false, ink, 0.48, Align::Left);
                    if let Some(pic) = thumb {
                        // the middle of the picture, square
                        let side = pic.w.min(pic.h) as f32;
                        let src = [(pic.w as f32 - side) / 2.0, (pic.h as f32 - side) / 2.0, side, side];
                        let tr_ = [rr[0] + rr[2] - 54.0, rr[1] + (rr[3] - 44.0) / 2.0, 44.0, 44.0];
                        ui.fill([tr_[0] - 1.0, tr_[1] - 1.0, 46.0, 46.0], 7.0, ink, 0.1);
                        ui.picture(tr_, &pic, src, 1.0);
                    }
                    // a thin line between notes, as in Apple Notes
                    if !selected && rows.get(k + 1).is_some_and(|n| matches!(n, Row::Note(j) if open != Some(*j))) {
                        chebrium::widgets::hline(ui, [rr[0] + 13.0, rr[1] + rr[3] + 0.5, rr[2] - 26.0, 1.0]);
                    }
                    self.note_rects.push((path.clone(), rr));
                    if hov && ui.click {
                        pick = Some(path);
                    }
                }
            }
        }
        if self.rows.is_empty() {
            let msg = if !self.query.trim().is_empty() { "No Results" } else { "No Notes" };
            ui.text(r[0] + r[2] / 2.0, area[1] + 80.0, msg, 14.0, true, ink, 0.4, Align::Center);
        }
        s.end(ui);
        if let Some(p) = pick {
            self.open_note(&p);
            self.focus = Focus::List;
        }
        used
    }

    fn draw_note(&mut self, ui: &mut Ui<'_>, r: [f32; 4], host: &mut Host) -> bool {
        let ink = ui.ink;
        let mut used = false;
        // ---- the toolbar: [menus] Aa ☑ 📎 🗑 ........ [search]
        let right_room = chrome::button_room(host)[1];
        let mut x = r[0] + 14.0;
        if !host.menu_bar {
            let menus = self.menus();
            let w = chrome::header_menus(ui, host, &menus, x, TOP_H / 2.0, (r[2] - 480.0).max(40.0));
            used |= ui.hit([x, 0.0, w, TOP_H]);
            x += w + if w > 0.0 { 8.0 } else { 0.0 };
        }
        let has = self.ed.is_some();
        let pill = |ui: &mut Ui<'_>, x: f32, n: usize| ui.fill([x, 10.0, n as f32 * 32.0 + 4.0, 32.0], 16.0, ink, 0.065);
        pill(ui, x, 4);
        let bx = |k: usize| x + 2.0 + 16.0 + k as f32 * 32.0;
        let checklist_on = self.ed.as_ref().is_some_and(|e| matches!(e.info(e.cur.line).block, Block::Check(_)));
        if widgets::round_button(ui, bx(0), TOP_H / 2.0, "type", Round::ink(30.0).glyph(16.0).enabled(has)) {
            self.format_at = [bx(0) - 15.0, TOP_H - 6.0];
            self.menu = Some(PopMenu::new(self.format_at, self.format_items()));
        }
        if widgets::round_button(ui, bx(1), TOP_H / 2.0, "circle-check", Round::ink(30.0).glyph(16.0).enabled(has).on(checklist_on)) {
            self.format(cmd::CHECKLIST);
        }
        if widgets::round_button(ui, bx(2), TOP_H / 2.0, "file-plus", Round::ink(30.0).glyph(16.0)) {
            self.choose_files();
        }
        if widgets::round_button(ui, bx(3), TOP_H / 2.0, "trash-2", Round::ink(30.0).glyph(16.0).enabled(has)) {
            self.command(cmd::DELETE, host);
        }
        used |= ui.hit([x, 10.0, 4.0 * 32.0 + 4.0, 32.0]);
        // the search field at the right
        let sw = (r[2] - (x - r[0]) - 4.0 * 32.0 - 40.0 - right_room).clamp(60.0, 230.0);
        let sr = [r[0] + r[2] - right_room - 14.0 - sw, 10.0, sw, 32.0];
        let searching = ui.edit_text("search").is_some();
        let hot = ui.hit(sr);
        let wash = ui.ease(0x5ea0_0001, if hot || searching { 1.0 } else { 0.0 }, 22.0);
        ui.fill(sr, 16.0, ink, 0.065 + 0.035 * wash);
        ui.glyph(sr[0] + 17.0, sr[1] + 16.0, 14.0, "search", ink, 0.55);
        if std::mem::take(&mut self.start_search) {
            ui.begin_edit("search", &self.query);
        }
        let mut q = self.query.clone();
        let fr = [sr[0] + 26.0, sr[1], sr[2] - 26.0 - if q.is_empty() { 0.0 } else { 26.0 }, sr[3]];
        ui.text_field_bare_sized(fr, "search", &mut q, 13.0);
        let typed = ui.edit_text("search").map(str::to_string).unwrap_or(q);
        if typed.is_empty() && ui.edit_text("search").is_none() {
            ui.text(fr[0] + 9.0, sr[1] + 20.5, "Search", 13.0, false, ink, 0.4, Align::Left);
        }
        if typed != self.query {
            self.query = typed;
            self.list_scroll = 0.0;
            self.refilter();
        }
        if !self.query.is_empty() && widgets::round_button(ui, sr[0] + sr[2] - 16.0, sr[1] + 16.0, "x", Round::ink(22.0).glyph(12.0)) {
            self.query.clear();
            self.refilter();
        }
        used |= hot;
        // ---- the note
        let area = [r[0], TOP_H, r[2], r[3] - TOP_H];
        self.editor_rect = area;
        let focused = self.focus == Focus::Editor;
        let stamp = self.open_index().map(|i| long_time(self.store.notes[i].modified)).unwrap_or_default();
        if let Some(ed) = &mut self.ed {
            let out = ed.draw(ui, area, &mut self.pics, focused, &stamp);
            if out.focus {
                self.focus = Focus::Editor;
            }
            if let Some(t) = out.tag {
                self.go(Place::Tag(t));
            }
            if let Some(o) = out.open {
                open_external(&o);
            }
            if let Some(t) = out.note {
                self.open_by_title(&t);
            }
        } else {
            let msg = if self.store.notes.iter().all(|n| n.folder == TRASH) { "Make a note with the pen button or Ctrl+N" } else { "No note is open" };
            ui.glyph(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0 - 30.0, 40.0, "sticky-note", ink, 0.18);
            ui.text(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0 + 14.0, msg, 13.5, false, ink, 0.45, Align::Center);
        }
        used
    }

    /// A `[[Title]]` link: the note with that title opens (the list is switched to show it), or the user is told there is none.
    fn open_by_title(&mut self, title: &str) {
        let want = title.trim().to_lowercase();
        let found = self.store.notes.iter().find(|n| n.folder != TRASH && n.title.to_lowercase() == want).map(|n| n.path.clone());
        match found {
            Some(p) => {
                if !self.shown.iter().any(|&i| self.store.notes[i].path == p) {
                    self.query.clear();
                    self.go(Place::All);
                }
                self.open_note(&p);
            }
            None => self.say(format!("{} “{}”", tr("No note called"), title.trim())),
        }
    }

    fn take_news(&mut self) {
        // files picked in the file dialog
        if let Some(inbox) = &self.chooser {
            let got: Vec<PathBuf> = inbox.drain().into_iter().flatten().collect();
            if !got.is_empty() {
                self.chooser = None;
                self.chooser_out = None;
                self.attach(&got);
            }
        }
        // the phone brought changes
        let changed = self.syncer.as_ref().is_some_and(|s| s.take_changed());
        if changed {
            self.reload_from_disk();
        }
    }

    /// Read the folder again (another program or the phone changed it); the open note follows when it is not being
    /// written.
    pub fn reload_from_disk(&mut self) {
        if self.ed.as_ref().is_some_and(|e| e.dirty) {
            return;
        }
        self.store.reload();
        self.refilter();
        if let Some(p) = self.open.clone() {
            if !p.exists() {
                self.ed = None;
                self.open = None;
                if let Some(&i) = self.shown.first() {
                    let q = self.store.notes[i].path.clone();
                    self.open_note(&q);
                }
            } else if let Some(ed) = &mut self.ed {
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                if text != ed.text() {
                    let (cur, scroll) = (ed.cur, ed.scroll);
                    let mut fresh = Editor::new(&text, ed.dir.clone());
                    fresh.set_caret(cur);
                    fresh.scroll = scroll;
                    *ed = fresh;
                }
            }
        }
    }

    pub fn draw_window(&mut self, ui: &mut Ui<'_>, size: [f32; 2], host: &mut Host) {
        chrome::resize_borders(ui, host, size);
        let [w, h] = size;
        let (ink, dark) = (ui.ink, ui.dark);
        let paper = if ink[0] > 0.5 { [0.0; 3] } else { [1.0; 3] };
        self.take_news();
        if self.pics.poll() {
            host.redraw = true;
        }
        if host.activated && !self.was_active {
            self.reload_from_disk();
        }
        self.was_active = host.activated;
        let held = self.menu.is_some().then(|| popmenu::shield(ui));
        let side = if self.sidebar && w > 620.0 { SIDE_W } else { 0.0 };
        let list_w = if w - side > 860.0 { 300.0 } else { ((w - side) * 0.36).clamp(210.0, 300.0) };
        // the sheet of paper right of the sidebar
        ui.fill([side, 0.0, w - side, h], 0.0, paper, if dark { 0.32 } else { 0.78 });
        ui.fill([side + list_w, TOP_H, 1.0, h - TOP_H], 0.0, ink, 0.08);
        let mut used = false;
        used |= self.draw_list(ui, [side, 0.0, list_w, h], host);
        used |= self.draw_note(ui, [side + list_w + 1.0, 0.0, w - side - list_w - 1.0, h], host);
        if side > 0.0 {
            used |= self.draw_sidebar(ui, h, host);
        } else {
            self.place_rects.clear();
        }
        self.typing_field = ui.editing();
        // ---- a note written a moment after the last key
        if let Some(ed) = &self.ed {
            if ed.dirty {
                if ed.edited.elapsed() >= SAVE_AFTER {
                    self.save_now();
                } else {
                    host.redraw = true;
                }
            }
        }
        // ---- a message that fades
        if let Some((text, at)) = self.notice.clone() {
            let age = at.elapsed().as_secs_f32();
            if age > 5.0 {
                self.notice = None;
            } else {
                let a = (5.0 - age).min(1.0);
                let tw = ui.measure_raw(&text, 12.5, false) + 32.0;
                let r = [(w - tw) / 2.0, h - 54.0, tw, 34.0];
                ui.glass(r, 17.0, a);
                ui.text_raw(w / 2.0, r[1] + 21.5, &text, 12.5, false, ink, a, Align::Center);
                host.redraw = true;
            }
        }
        chrome::integrated(ui, host, size, TOP_H, used);
        // ---- the context menu, over everything
        if let (Some(m), Some(held)) = (self.menu.as_mut(), held) {
            let out = m.draw(ui, held, size);
            host.redraw |= m.animating();
            match out {
                Outcome::Open => {}
                Outcome::Chosen(id) => {
                    self.menu = None;
                    self.command(id, host);
                }
                Outcome::Closed => {
                    self.menu = None;
                    self.menu_note = None;
                    self.menu_folder = None;
                }
            }
            host.redraw = true;
        }
    }

    /// The keys of the list (Up/Down, Delete, Enter).
    fn list_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(at) = self.open_index().and_then(|i| self.shown.iter().position(|&j| j == i)) else {
            if matches!(ev.keysym, Keysym::Down) {
                if let Some(&i) = self.shown.first() {
                    let p = self.store.notes[i].path.clone();
                    self.open_note(&p);
                    return true;
                }
            }
            return false;
        };
        let to = match ev.keysym {
            Keysym::Up => at.saturating_sub(1),
            Keysym::Down => (at + 1).min(self.shown.len() - 1),
            Keysym::Delete => {
                let p = self.store.notes[self.shown[at]].path.clone();
                self.delete_note(&p);
                return true;
            }
            Keysym::Return | Keysym::KP_Enter | Keysym::Right | Keysym::Tab => {
                self.focus = Focus::Editor;
                return true;
            }
            _ => return false,
        };
        let p = self.store.notes[self.shown[to]].path.clone();
        self.open_note(&p);
        // keep it in view
        let mut top = 0.0;
        for row in &self.rows {
            if *row == Row::Note(self.shown[to]) {
                break;
            }
            top += if matches!(row, Row::Head(_)) { HEAD_H } else { NOTE_H };
        }
        widgets::reveal(&mut self.list_scroll, top - HEAD_H, top + NOTE_H, 400.0);
        true
    }
}

impl App for Notes {
    fn start(&mut self, waker: Waker) {
        self.pics.connect(waker.clone());
        if let Some(s) = &self.syncer {
            s.connect(waker.clone());
        }
        self.waker = Some(waker);
    }

    fn draw(&mut self, ui: &mut Ui<'_>, size: [f32; 2], host: &mut Host) {
        self.draw_window(ui, size, host);
        if host.quit {
            self.close_note();
        }
    }

    fn raw_key(&mut self, ev: &KeyEvent, m: &Modifiers, _serial: u32, host: &mut Host) -> bool {
        host.redraw = true;
        if let Some(menu) = &mut self.menu {
            let k = match ev.keysym {
                Keysym::Return | Keysym::KP_Enter => Some(Key::Enter),
                Keysym::Escape => Some(Key::Esc),
                Keysym::Up => Some(Key::Up),
                Keysym::Down => Some(Key::Down),
                Keysym::Left => Some(Key::Left),
                Keysym::Right => Some(Key::Right),
                _ => None,
            };
            if let Some(k) = k {
                menu.key(k);
            }
            return true;
        }
        if self.typing_field {
            // Down from the search goes into the results
            if ev.keysym == Keysym::Down && !self.shown.is_empty() {
                return false;
            }
            return false;
        }
        if m.ctrl && !m.alt {
            match ev.raw_code {
                49 if m.shift => {
                    self.new_folder();
                    return true;
                }
                49 => {
                    self.new_note();
                    return true;
                }
                33 => {
                    self.start_search = true;
                    return true;
                }
                31 => {
                    self.save_now();
                    return true;
                }
                43 => {
                    self.sidebar = !self.sidebar;
                    return true;
                }
                _ => {}
            }
        }
        if self.focus == Focus::Editor {
            if let Some(ed) = &mut self.ed {
                match ed.key(ev, m) {
                    KeyDone::Done => return true,
                    KeyDone::Copy(t) => {
                        host.copy = Some(t);
                        return true;
                    }
                    KeyDone::Paste => {
                        self.paste(host);
                        return true;
                    }
                    KeyDone::Ignored => {
                        if ev.keysym == Keysym::Escape {
                            self.focus = Focus::List;
                            return true;
                        }
                    }
                }
            }
            return false;
        }
        if m.ctrl {
            return false;
        }
        self.list_key(ev)
    }

    fn key(&mut self, _key: Key, _mods: KeyMods, _host: &mut Host) {}

    fn raw_pointer(&mut self, event: &PointerEvt, _mods: &Modifiers, host: &mut Host) -> bool {
        if let PointerKind::Press { button: 0x111, .. } = event.kind {
            self.context_menu(event.pos);
            host.redraw = true;
            return true;
        }
        false
    }

    fn clipboard(&mut self, text: String, host: &mut Host) {
        if let Some(ed) = &mut self.ed {
            ed.insert(&text);
            self.focus = Focus::Editor;
            host.redraw = true;
        }
    }

    fn dropped(&mut self, files: Vec<PathBuf>, text: String, host: &mut Host) {
        if !files.is_empty() {
            self.attach(&files);
        } else if !text.is_empty() {
            if let Some(ed) = &mut self.ed {
                ed.insert(&text);
            }
        }
        host.redraw = true;
    }

    fn menus(&self) -> Vec<Menu> {
        let has = self.ed.is_some();
        let sel = self.ed.as_ref().is_some_and(|e| e.selection().is_some());
        vec![
            Menu::new(
                "File",
                vec![
                    Item::new(cmd::NEW_NOTE, "New Note").key("Ctrl+N").icon("notebook-pen"),
                    Item::new(cmd::NEW_FOLDER, "New Folder").key("Ctrl+Shift+N").icon("folder-plus"),
                    Item::sep(),
                    Item::new(cmd::ATTACH, "Attach File…").icon("file-plus"),
                    Item::new(cmd::SYNC_NOW, "Sync with Phone").icon("smartphone").enabled(self.syncer.as_ref().is_some_and(|s| !s.status().devices.is_empty())),
                    Item::sep(),
                    Item::new(cmd::PIN, "Pin Note").icon("pin").enabled(has),
                    Item::new(cmd::SHOW_IN_FILES, "Show in Files").enabled(has),
                    Item::new(cmd::DELETE, "Delete Note").icon("trash-2").enabled(has),
                ],
            ),
            Menu::new(
                "Edit",
                vec![
                    Item::new(cmd::UNDO, "Undo").key("Ctrl+Z").icon("undo-2").enabled(self.ed.as_ref().is_some_and(|e| e.can_undo())),
                    Item::new(cmd::REDO, "Redo").key("Ctrl+Shift+Z").icon("redo-2").enabled(self.ed.as_ref().is_some_and(|e| e.can_redo())),
                    Item::sep(),
                    Item::new(cmd::CUT, "Cut").key("Ctrl+X").icon("scissors").enabled(sel),
                    Item::new(cmd::COPY, "Copy").key("Ctrl+C").icon("copy").enabled(sel),
                    Item::new(cmd::PASTE, "Paste").key("Ctrl+V").icon("clipboard-paste").enabled(has),
                    Item::new(cmd::SELECT_ALL, "Select All").key("Ctrl+A").enabled(has),
                    Item::sep(),
                    Item::new(cmd::FIND, "Find").key("Ctrl+F").icon("search"),
                ],
            ),
            Menu::new("Format", self.format_items().into_iter().map(|i| i.enabled(has)).collect()),
            Menu::new("View", vec![Item::new(cmd::SIDEBAR, "Show Folders").checked(self.sidebar).key("Ctrl+\\")]),
        ]
    }

    fn menu_action(&mut self, id: u32, host: &mut Host) {
        self.command(id, host);
    }
}

fn main() {
    let root = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(store::default_root);
    let mut app = Notes::new(root, true);
    app.pics.at_once = false;
    app::run(Config::new("Notes", "memrium-notes").size(1100, 700).min_size(640, 400).decorations(Decorations::Client), app);
}
