//! The notes on disk: one Markdown file per note under the notes folder (`$MEMRIUM_NOTES_DIR`, else `~/Notes`), a
//! folder of notes per subfolder (one level), pictures and attached files in a hidden `.attachments` folder beside the
//! notes that use them (linked by relative paths, so the files read well in any Markdown program and on the phone),
//! and deleted notes in `.trash` (shown as "Recently Deleted").

use crate::md;
use std::fs;
use std::path::{Path, PathBuf};

pub const ATTACH: &str = ".attachments";
pub const TRASH: &str = ".trash";
const PINS: &str = ".pinned";

/// One note as the lists show it.
#[derive(Clone, Debug)]
pub struct Note {
    pub path: PathBuf,
    /// the folder it is in, relative to the root ("" = the root, `.trash` = deleted)
    pub folder: String,
    pub title: String,
    /// the first words after the title
    pub preview: String,
    /// seconds since 1970
    pub modified: u64,
    pub tags: Vec<String>,
    /// kept at the top of the list (`.pinned` in the root)
    pub pinned: bool,
    /// the first picture in it, for the list's thumbnail
    pub image: Option<PathBuf>,
    /// the whole text in lower case, for search
    pub lower: String,
}

pub struct Store {
    pub root: PathBuf,
    /// newest first
    pub notes: Vec<Note>,
    /// the folders, sorted by name (the root is not one of them)
    pub folders: Vec<String>,
    /// the pinned notes, as paths from the root
    pub pins: Vec<String>,
}

pub fn default_root() -> PathBuf {
    if let Some(d) = std::env::var_os("MEMRIUM_NOTES_DIR") {
        return PathBuf::from(d);
    }
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp")).join("Notes")
}

pub fn mtime(p: &Path) -> u64 {
    fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs())
}

/// What the list shows of a note's text: its title and the first words after it.
pub fn title_and_preview(text: &str) -> (String, String) {
    let mut title = String::new();
    let mut preview = String::new();
    for l in text.lines() {
        let words = md::plain_text(l);
        let words = words.trim();
        if words.is_empty() {
            continue;
        }
        if title.is_empty() {
            title = words.to_string();
        } else {
            if !preview.is_empty() {
                preview.push(' ');
            }
            preview += words;
            if preview.chars().count() > 120 {
                break;
            }
        }
    }
    (title, preview)
}

fn read_note(path: &Path, folder: &str) -> Option<Note> {
    let text = fs::read_to_string(path).ok()?;
    let (title, preview) = title_and_preview(&text);
    let dir = path.parent().unwrap_or(Path::new("."));
    let image = text.lines().find_map(|l| match md::line(l).block {
        md::Block::Image(p) => Some(resolve(dir, &p)),
        _ => None,
    });
    let title = if title.is_empty() { "New Note".to_string() } else { title };
    Some(Note { path: path.to_path_buf(), folder: folder.to_string(), title, preview, modified: mtime(path), tags: md::tags(&text), pinned: false, image, lower: text.to_lowercase() })
}

/// A path written in a note, made absolute against the note's folder.
pub fn resolve(dir: &Path, p: &str) -> PathBuf {
    let p = percent_decode(p);
    let p = p.strip_prefix("file://").unwrap_or(&p);
    if p.starts_with('/') {
        PathBuf::from(p)
    } else if let Some(rest) = p.strip_prefix("~/") {
        std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest)
    } else {
        dir.join(p)
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A file name for a path in a note: spaces and brackets written so that Markdown readers keep it whole.
pub fn link_path(rel: &str) -> String {
    rel.chars().map(|c| match c {
        ' ' => "%20".to_string(),
        '(' => "%28".to_string(),
        ')' => "%29".to_string(),
        c => c.to_string(),
    }).collect()
}

fn is_note(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown") || e.eq_ignore_ascii_case("txt"))
}

impl Store {
    pub fn open(root: PathBuf) -> Store {
        let _ = fs::create_dir_all(&root);
        let pins = fs::read_to_string(root.join(PINS)).map(|t| t.lines().filter(|l| !l.is_empty()).map(String::from).collect()).unwrap_or_default();
        let mut s = Store { root, notes: Vec::new(), folders: Vec::new(), pins };
        s.reload();
        s
    }

    /// Read the folder again.
    pub fn reload(&mut self) {
        let mut notes = Vec::new();
        let mut folders = Vec::new();
        let scan = |dir: &Path, folder: &str, notes: &mut Vec<Note>| {
            if let Ok(rd) = fs::read_dir(dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_file() && is_note(&p) {
                        if let Some(n) = read_note(&p, folder) {
                            notes.push(n);
                        }
                    }
                }
            }
        };
        scan(&self.root, "", &mut notes);
        if let Ok(rd) = fs::read_dir(&self.root) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir() && !name.starts_with('.') {
                    scan(&e.path(), &name, &mut notes);
                    folders.push(name);
                }
            }
        }
        scan(&self.root.join(TRASH), TRASH, &mut notes);
        folders.sort_by_key(|f| f.to_lowercase());
        notes.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.title.cmp(&b.title)));
        for n in notes.iter_mut() {
            n.pinned = self.pins.contains(&self.rel(&n.path));
        }
        self.notes = notes;
        self.folders = folders;
    }

    /// A note's path from the root, the way pins are kept.
    fn rel(&self, p: &Path) -> String {
        p.strip_prefix(&self.root).unwrap_or(p).to_string_lossy().into_owned()
    }

    fn write_pins(&self) {
        let _ = fs::write(self.root.join(PINS), self.pins.join("\n") + "\n");
    }

    pub fn is_pinned(&self, p: &Path) -> bool {
        self.pins.contains(&self.rel(p))
    }

    /// Pin a note to the top of the lists, or let it go.
    pub fn toggle_pin(&mut self, p: &Path) {
        let r = self.rel(p);
        if let Some(i) = self.pins.iter().position(|x| *x == r) {
            self.pins.remove(i);
        } else {
            self.pins.push(r);
        }
        self.write_pins();
        let on = self.is_pinned(p);
        for n in self.notes.iter_mut().filter(|n| n.path == p) {
            n.pinned = on;
        }
    }

    /// A pinned note that was renamed or moved stays pinned.
    fn repin(&mut self, from: &Path, to: &Path) {
        let (a, b) = (self.rel(from), self.rel(to));
        if a == b {
            return;
        }
        if let Some(i) = self.pins.iter().position(|x| *x == a) {
            self.pins[i] = b;
            self.write_pins();
        }
    }

    pub fn dir_of(&self, folder: &str) -> PathBuf {
        if folder.is_empty() {
            self.root.clone()
        } else {
            self.root.join(folder)
        }
    }

    /// Every tag with the number of notes that have it, most used first.
    pub fn tags(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = Vec::new();
        for n in self.notes.iter().filter(|n| n.folder != TRASH) {
            for t in &n.tags {
                match out.iter_mut().find(|(x, _)| x == t) {
                    Some((_, c)) => *c += 1,
                    None => out.push((t.clone(), 1)),
                }
            }
        }
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out
    }

    /// A new empty note in `folder`; returns its path.
    pub fn create(&mut self, folder: &str) -> std::io::Result<PathBuf> {
        let dir = self.dir_of(folder);
        fs::create_dir_all(&dir)?;
        let path = unique(&dir, "New Note", "md");
        fs::write(&path, "# \n")?;
        self.reload();
        Ok(path)
    }

    pub fn create_folder(&mut self, name: &str) -> std::io::Result<String> {
        let name = clean_name(name);
        let name = if name.is_empty() { "New Folder".to_string() } else { name };
        let path = unique(&self.root, &name, "");
        fs::create_dir_all(&path)?;
        self.reload();
        Ok(path.file_name().unwrap().to_string_lossy().into_owned())
    }

    pub fn rename_folder(&mut self, old: &str, new: &str) -> std::io::Result<String> {
        let new = clean_name(new);
        if new.is_empty() || new == old {
            return Ok(old.to_string());
        }
        let to = unique(&self.root, &new, "");
        fs::rename(self.root.join(old), &to)?;
        self.reload();
        Ok(to.file_name().unwrap().to_string_lossy().into_owned())
    }

    /// Delete a folder: its notes go to Recently Deleted, then the folder itself goes.
    pub fn delete_folder(&mut self, folder: &str) -> std::io::Result<()> {
        let paths: Vec<PathBuf> = self.notes.iter().filter(|n| n.folder == folder).map(|n| n.path.clone()).collect();
        for p in paths {
            self.move_note(&p, TRASH)?;
        }
        let dir = self.root.join(folder);
        let _ = fs::remove_dir_all(dir.join(ATTACH));
        fs::remove_dir(&dir).or_else(|_| fs::remove_dir_all(&dir))?;
        self.reload();
        Ok(())
    }

    /// Move a note (and the attachments it links to) into another folder; returns where it went.
    pub fn move_note(&mut self, path: &Path, folder: &str) -> std::io::Result<PathBuf> {
        let from_dir = path.parent().unwrap_or(&self.root).to_path_buf();
        let to_dir = self.dir_of(folder);
        if from_dir == to_dir {
            return Ok(path.to_path_buf());
        }
        fs::create_dir_all(&to_dir)?;
        let text = fs::read_to_string(path)?;
        // the files it links to inside its folder's attachments come along
        for rel in attachments_of(&text) {
            let src = from_dir.join(&rel);
            if src.is_file() {
                let dst = to_dir.join(&rel);
                if let Some(d) = dst.parent() {
                    fs::create_dir_all(d)?;
                }
                if !dst.exists() {
                    if fs::rename(&src, &dst).is_err() {
                        fs::copy(&src, &dst)?;
                        let _ = fs::remove_file(&src);
                    }
                }
            }
        }
        let stem = path.file_stem().map_or("Note".to_string(), |s| s.to_string_lossy().into_owned());
        let ext = path.extension().map_or("md".to_string(), |s| s.to_string_lossy().into_owned());
        let to = unique(&to_dir, &stem, &ext);
        fs::rename(path, &to).or_else(|_| fs::copy(path, &to).and_then(|_| fs::remove_file(path)))?;
        self.repin(path, &to);
        self.reload();
        Ok(to)
    }

    /// Delete a note: into Recently Deleted, or for good when it is there already.
    pub fn delete(&mut self, path: &Path) -> std::io::Result<Option<PathBuf>> {
        let in_trash = path.parent() == Some(&self.root.join(TRASH));
        if in_trash {
            let text = fs::read_to_string(path).unwrap_or_default();
            for rel in attachments_of(&text) {
                let _ = fs::remove_file(self.root.join(TRASH).join(rel));
            }
            fs::remove_file(path)?;
            self.reload();
            Ok(None)
        } else {
            self.move_note(path, TRASH).map(Some)
        }
    }

    /// Empty Recently Deleted.
    pub fn empty_trash(&mut self) -> std::io::Result<()> {
        let t = self.root.join(TRASH);
        if t.exists() {
            fs::remove_dir_all(&t)?;
        }
        self.reload();
        Ok(())
    }

    /// Write a note and give it the name of its title (the first line); returns its path, which changes with a rename.
    pub fn save(&mut self, path: &Path, text: &str) -> std::io::Result<PathBuf> {
        let dir = path.parent().unwrap_or(&self.root).to_path_buf();
        let tmp = dir.join(format!(".{}.saving", path.file_name().map_or("note".into(), |n| n.to_string_lossy())));
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)?;
        let (title, _) = title_and_preview(text);
        let want = clean_name(&title);
        let want = if want.is_empty() { "New Note".to_string() } else { want };
        let stem = path.file_stem().map_or(String::new(), |s| s.to_string_lossy().into_owned());
        let mut at = path.to_path_buf();
        // (`Note 2` stays `Note 2` while the title is `Note`)
        let same = stem == want || stem.strip_prefix(&want).is_some_and(|r| r.strip_prefix(' ').is_some_and(|n| n.parse::<u32>().is_ok()));
        if !same {
            let ext = path.extension().map_or("md".to_string(), |s| s.to_string_lossy().into_owned());
            let to = unique(&dir, &want, &ext);
            if fs::rename(path, &to).is_ok() {
                self.repin(path, &to);
                at = to;
            }
        }
        // the list follows without reading every note again
        let folder = self.notes.iter().find(|n| n.path == path).map(|n| n.folder.clone()).unwrap_or_default();
        self.notes.retain(|n| n.path != path);
        if let Some(mut n) = read_note(&at, &folder) {
            n.pinned = self.is_pinned(&at);
            self.notes.insert(0, n);
        }
        Ok(at)
    }

    /// Copy a file into the attachments of `folder`; returns the path to write in the note (relative to the note).
    pub fn attach(&self, folder: &str, file: &Path) -> std::io::Result<String> {
        let dir = self.dir_of(folder).join(ATTACH);
        fs::create_dir_all(&dir)?;
        let stem = file.file_stem().map_or("file".to_string(), |s| s.to_string_lossy().into_owned());
        let ext = file.extension().map_or(String::new(), |s| s.to_string_lossy().into_owned());
        let to = unique(&dir, &stem, &ext);
        fs::copy(file, &to)?;
        Ok(format!("{ATTACH}/{}", to.file_name().unwrap().to_string_lossy()))
    }

    /// Room for new bytes (a pasted picture) in the attachments of `folder`: (absolute path, path for the note).
    pub fn attach_new(&self, folder: &str, stem: &str, ext: &str) -> std::io::Result<(PathBuf, String)> {
        let dir = self.dir_of(folder).join(ATTACH);
        fs::create_dir_all(&dir)?;
        let to = unique(&dir, stem, ext);
        let rel = format!("{ATTACH}/{}", to.file_name().unwrap().to_string_lossy());
        Ok((to, rel))
    }

    /// The notes matching `query` (words that must all be found; `#word` must be a tag), among `notes`.
    pub fn matches(n: &Note, query: &str) -> bool {
        query.split_whitespace().all(|w| {
            let w = w.to_lowercase();
            match w.strip_prefix('#') {
                Some(t) if !t.is_empty() => n.tags.iter().any(|x| x == t || x.starts_with(&format!("{t}/"))),
                _ => n.lower.contains(&w) || n.title.to_lowercase().contains(&w),
            }
        })
    }
}

/// The relative paths a note links to inside the attachments folder.
pub fn attachments_of(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find(&format!("]({ATTACH}/")) {
        let tail = &rest[i + 2..];
        let end = tail.find(')').unwrap_or(tail.len());
        out.push(percent_decode(&tail[..end]));
        rest = &tail[end..];
    }
    out
}

/// A name that is safe as a file name (no slashes, not hidden, not too long).
pub fn clean_name(s: &str) -> String {
    let s: String = s.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '\0' | '\n' | '\r' | '\t') { ' ' } else { c }).collect();
    let s = s.trim().trim_start_matches('.').trim();
    s.chars().take(80).collect::<String>().trim().to_string()
}

/// `dir/stem.ext`, or `dir/stem 2.ext`... when that is taken (`ext` empty = a folder).
pub fn unique(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let name = |n: u32| {
        let s = if n < 2 { stem.to_string() } else { format!("{stem} {n}") };
        if ext.is_empty() {
            s
        } else {
            format!("{s}.{ext}")
        }
    };
    let mut n = 1;
    loop {
        let p = dir.join(name(n));
        if !p.exists() {
            return p;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("memrium-notes-store-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_pinned_note_stays_pinned_through_a_rename_a_move_and_a_restart() {
        let root = temp("pin");
        let mut s = Store::open(root.clone());
        let p = s.create("").unwrap();
        let p = s.save(&p, "# First title\nbody").unwrap();
        s.toggle_pin(&p);
        assert!(s.is_pinned(&p));
        // the title changes, so the file is renamed
        let p = s.save(&p, "# Second title\nbody").unwrap();
        assert!(s.is_pinned(&p), "pinned after a rename");
        s.create_folder("Work").unwrap();
        let p = s.move_note(&p, "Work").unwrap();
        assert!(s.is_pinned(&p), "pinned after a move");
        let s2 = Store::open(root.clone());
        assert!(s2.notes.iter().any(|n| n.pinned && n.title == "Second title"), "pinned after a restart");
        let mut s = s2;
        s.toggle_pin(&p);
        assert!(!s.is_pinned(&p));
    }

    #[test]
    fn notes_are_named_after_their_titles_and_move_with_their_pictures() {
        let root = temp("save");
        let mut s = Store::open(root.clone());
        let p = s.create("").unwrap();
        assert_eq!(p, root.join("New Note.md"));
        let p = s.save(&p, "# Shopping list\n- [ ] milk #food\n").unwrap();
        assert_eq!(p, root.join("Shopping list.md"));
        assert_eq!(s.notes[0].title, "Shopping list");
        assert_eq!(s.notes[0].preview, "milk #food");
        assert_eq!(s.tags(), vec![("food".to_string(), 1)]);
        // a picture
        let pic = root.join("pic.png");
        fs::write(&pic, b"png").unwrap();
        let rel = s.attach("", &pic).unwrap();
        assert_eq!(rel, ".attachments/pic.png");
        let p = s.save(&p, &format!("# Shopping list\n![]({rel})\n")).unwrap();
        s.create_folder("Home").unwrap();
        let moved = s.move_note(&p, "Home").unwrap();
        assert_eq!(moved, root.join("Home/Shopping list.md"));
        assert!(root.join("Home/.attachments/pic.png").exists());
        assert!(!root.join(".attachments/pic.png").exists());
        assert_eq!(s.notes.iter().find(|n| n.path == moved).unwrap().image, Some(root.join("Home/.attachments/pic.png")));
        // deleted twice = gone
        let t = s.delete(&moved).unwrap().unwrap();
        assert_eq!(t, root.join(".trash/Shopping list.md"));
        assert!(root.join(".trash/.attachments/pic.png").exists());
        assert!(s.delete(&t).unwrap().is_none());
        assert!(!t.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn search_takes_words_and_tags() {
        let n = Note { path: "a.md".into(), folder: String::new(), title: "Trip".into(), preview: String::new(), modified: 0, pinned: false, tags: vec!["travel/italy".into()], image: None, lower: "# trip\nrome and milan #travel/italy".into() };
        assert!(Store::matches(&n, "Rome milan"));
        assert!(!Store::matches(&n, "rome paris"));
        assert!(Store::matches(&n, "#travel"));
        assert!(!Store::matches(&n, "#trav"));
    }
}
