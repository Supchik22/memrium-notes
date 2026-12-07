//! Keeping the notes the same on the phone, through Memrium Link: a paired phone that is connected is a folder under
//! `$XDG_RUNTIME_DIR/memrium-link/<name>` (see LINK.md), and the notes live there in `Documents/Notes`, as the same
//! Markdown files, so any notes or Markdown app on the phone reads them.
//!
//! Two-way, by file: what was changed on one side since the last sync is copied to the other; a file changed on both
//! sides is kept twice (the phone's copy as `Name (phone).md`); a file deleted on one side is deleted on the other only
//! when it was synced before and not changed since (else it comes back). What was seen at the last sync (each file's
//! time and size on both sides) is kept in `<notes>/.sync/<device>.json`. Recently Deleted and the state folder
//! itself are not synced.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use chebrium::app::Waker;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

/// Where the notes go on the phone.
pub const PHONE_DIR: &str = "Documents/Notes";
const STATE_DIR: &str = ".sync";

/// The connected phones: (name, folder of its notes).
pub fn devices() -> Vec<(String, PathBuf)> {
    let base = match std::env::var_os("MEMRIUM_NOTES_LINK") {
        Some(d) => PathBuf::from(d),
        None => match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(d) => PathBuf::from(d).join("memrium-link"),
            None => return Vec::new(),
        },
    };
    let Ok(rd) = fs::read_dir(&base) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        // (a device that went away leaves a mount point that cannot be read)
        .filter(|e| fs::read_dir(e.path()).is_ok_and(|mut d| d.next().is_some()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().join(PHONE_DIR)))
        .collect();
    out.sort();
    out
}

/// A file as seen at one moment: modification time (ns) and size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub time: u128,
    pub size: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    /// relative path -> (here, phone) at the last sync
    files: BTreeMap<String, (Seen, Seen)>,
    /// seconds since 1970 of the last sync that went through
    last: u64,
}

/// What a sync did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub device: String,
    /// copied to the phone, copied from it, deleted here, deleted there, kept twice
    pub sent: usize,
    pub got: usize,
    pub removed_here: usize,
    pub removed_there: usize,
    pub conflicts: usize,
    pub error: Option<String>,
    pub when: u64,
}

impl Report {
    pub fn changed_here(&self) -> bool {
        self.got + self.removed_here + self.conflicts > 0
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn seen(p: &Path) -> Option<Seen> {
    let m = fs::metadata(p).ok()?;
    let time = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    Some(Seen { time, size: m.len() })
}

/// Every file under `root` worth syncing, by relative path.
fn list(root: &Path) -> BTreeMap<String, Seen> {
    let mut out = BTreeMap::new();
    fn walk(root: &Path, dir: &Path, depth: usize, out: &mut BTreeMap<String, Seen>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let p = e.path();
            // our own state, deleted notes, half-written files
            if name == STATE_DIR || name == crate::store::TRASH || name.ends_with(".saving") || name.ends_with(".part") {
                continue;
            }
            if p.is_dir() {
                if depth < 3 {
                    walk(root, &p, depth + 1, out);
                }
            } else if let (Ok(rel), Some(s)) = (p.strip_prefix(root), seen(&p)) {
                out.insert(rel.to_string_lossy().into_owned(), s);
            }
        }
    }
    walk(root, root, 0, &mut out);
    out
}

fn state_path(local: &Path, device: &str) -> PathBuf {
    local.join(STATE_DIR).join(format!("{}.json", crate::store::clean_name(device)))
}

/// When this device was last synced (seconds since 1970), if ever.
#[cfg_attr(not(test), allow(dead_code))]
pub fn last_sync(local: &Path, device: &str) -> Option<u64> {
    let s: State = serde_json::from_str(&fs::read_to_string(state_path(local, device)).ok()?).ok()?;
    (s.last > 0).then_some(s.last)
}

/// Copy `from` to `to` through a temporary name, so the other side never reads half a file.
fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(d) = to.parent() {
        fs::create_dir_all(d)?;
    }
    let tmp = to.with_file_name(format!(".{}.part", to.file_name().map_or("f".into(), |n| n.to_string_lossy())));
    fs::copy(from, &tmp)?;
    fs::rename(&tmp, to).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn conflict_name(rel: &str) -> String {
    let p = Path::new(rel);
    let stem = p.file_stem().map_or(String::new(), |s| s.to_string_lossy().into_owned());
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let name = format!("{stem} (phone){ext}");
    match p.parent().filter(|d| !d.as_os_str().is_empty()) {
        Some(d) => d.join(name).to_string_lossy().into_owned(),
        None => name,
    }
}

/// Sync the notes folder `local` with `remote` (the phone's notes folder), remembering under `device`.
pub fn sync(local: &Path, remote: &Path, device: &str) -> Report {
    let mut r = Report { device: device.to_string(), ..Report::default() };
    let sp = state_path(local, device);
    let mut st: State = fs::read_to_string(&sp).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if let Err(e) = fs::create_dir_all(remote) {
        r.error = Some(write_error(&e));
        return r;
    }
    let here = list(local);
    let there = list(remote);
    let names: BTreeSet<String> = here.keys().chain(there.keys()).chain(st.files.keys()).cloned().collect();
    let mut next: BTreeMap<String, (Seen, Seen)> = BTreeMap::new();
    let fail = |e: std::io::Error, r: &mut Report| {
        if r.error.is_none() {
            r.error = Some(write_error(&e));
        }
    };
    for rel in names {
        let (h, t, was) = (here.get(&rel).copied(), there.get(&rel).copied(), st.files.get(&rel).copied());
        let (lp, rp) = (local.join(&rel), remote.join(&rel));
        let changed_h = |h: Seen| was.is_none_or(|(w, _)| w != h);
        let changed_t = |t: Seen| was.is_none_or(|(_, w)| w != t);
        match (h, t) {
            (Some(h), Some(t)) => {
                let (ch, ct) = (changed_h(h), changed_t(t));
                if was.is_none() && h.size == t.size && fs::read(&lp).ok() == fs::read(&rp).ok() {
                    // the same file on both sides already (a first sync)
                    next.insert(rel, (h, t));
                } else if ch && !ct {
                    match copy(&lp, &rp) {
                        Ok(()) => {
                            r.sent += 1;
                            next.insert(rel, (h, seen(&rp).unwrap_or(t)));
                        }
                        Err(e) => fail(e, &mut r),
                    }
                } else if ct && !ch {
                    match copy(&rp, &lp) {
                        Ok(()) => {
                            r.got += 1;
                            next.insert(rel, (seen(&lp).unwrap_or(h), t));
                        }
                        Err(e) => fail(e, &mut r),
                    }
                } else if ch && ct {
                    // changed on both: ours stays, the phone's is kept beside it (and goes back to the phone as its own file)
                    let other = conflict_name(&rel);
                    let lo = local.join(&other);
                    match copy(&rp, &lo).and_then(|_| copy(&lp, &rp)) {
                        Ok(()) => {
                            r.conflicts += 1;
                            r.sent += 1;
                            next.insert(rel, (h, seen(&rp).unwrap_or(t)));
                        }
                        Err(e) => fail(e, &mut r),
                    }
                } else {
                    next.insert(rel, (h, t));
                }
            }
            (Some(h), None) => {
                if was.is_some() && !changed_h(h) {
                    // deleted on the phone
                    match fs::remove_file(&lp) {
                        Ok(()) => r.removed_here += 1,
                        Err(e) => fail(e, &mut r),
                    }
                } else {
                    match copy(&lp, &rp) {
                        Ok(()) => {
                            r.sent += 1;
                            next.insert(rel, (h, seen(&rp).unwrap_or_default()));
                        }
                        Err(e) => fail(e, &mut r),
                    }
                }
            }
            (None, Some(t)) => {
                if was.is_some() && !changed_t(t) {
                    // deleted here
                    match fs::remove_file(&rp) {
                        Ok(()) => r.removed_there += 1,
                        Err(e) => fail(e, &mut r),
                    }
                } else {
                    match copy(&rp, &lp) {
                        Ok(()) => {
                            r.got += 1;
                            next.insert(rel, (seen(&lp).unwrap_or_default(), t));
                        }
                        Err(e) => fail(e, &mut r),
                    }
                }
            }
            (None, None) => {}
        }
    }
    st.files = next;
    r.when = now();
    if r.error.is_none() {
        st.last = r.when;
    }
    let _ = fs::create_dir_all(sp.parent().unwrap());
    let _ = fs::write(&sp, serde_json::to_string(&st).unwrap_or_default());
    r
}

fn write_error(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        // the phone's switch "Let the computer change files" is off
        Some(libc::EROFS) | Some(libc::EACCES) | Some(libc::EPERM) => "The phone does not let the computer change files".to_string(),
        _ => e.to_string(),
    }
}

/// What the window shows of the syncing.
#[derive(Clone, Debug, Default)]
pub struct Status {
    /// the phones connected now
    pub devices: Vec<String>,
    pub busy: bool,
    pub last: Option<Report>,
}

/// Syncing on a thread of its own: every half minute while a phone is connected, a moment after a note was written, and
/// at once when asked. It wakes the window only when something changed here or something went wrong.
pub struct Syncer {
    status: Arc<Mutex<Status>>,
    kick: mpsc::Sender<bool>,
    changed: Arc<AtomicBool>,
    waker: Arc<Mutex<Option<Waker>>>,
}

impl Syncer {
    pub fn start(root: PathBuf) -> Syncer {
        let status = Arc::new(Mutex::new(Status::default()));
        let changed = Arc::new(AtomicBool::new(false));
        let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let (kick, rx) = mpsc::channel::<bool>();
        let (st, ch, wk) = (status.clone(), changed.clone(), waker.clone());
        std::thread::spawn(move || {
            let wake = || {
                if let Some(w) = wk.lock().ok().and_then(|g| g.clone()) {
                    w.wake();
                }
            };
            let mut first = true;
            loop {
                let manual = if std::mem::take(&mut first) {
                    false
                } else {
                    match rx.recv_timeout(Duration::from_secs(30)) {
                        Ok(m) => {
                            // a burst of saves is one sync
                            if !m {
                                std::thread::sleep(Duration::from_secs(2));
                            }
                            let mut m = m;
                            while let Ok(x) = rx.try_recv() {
                                m |= x;
                            }
                            m
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => false,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                };
                let devs = devices();
                let names: Vec<String> = devs.iter().map(|(n, _)| n.clone()).collect();
                let mut tell = manual;
                if let Ok(mut s) = st.lock() {
                    if s.devices != names {
                        s.devices = names;
                        tell = true;
                    }
                }
                for (name, path) in devs {
                    if let Ok(mut s) = st.lock() {
                        s.busy = true;
                    }
                    if manual {
                        wake();
                    }
                    let r = sync(&root, &path, &name);
                    if r.changed_here() {
                        ch.store(true, Ordering::SeqCst);
                        tell = true;
                    }
                    if let Ok(mut s) = st.lock() {
                        if s.last.as_ref().map(|l| &l.error) != Some(&r.error) {
                            tell = true;
                        }
                        s.last = Some(r);
                        s.busy = false;
                    }
                }
                if tell {
                    wake();
                }
            }
        });
        Syncer { status, kick, changed, waker }
    }

    pub fn connect(&self, w: Waker) {
        if let Ok(mut g) = self.waker.lock() {
            *g = Some(w);
        }
    }

    /// Sync soon (`now`: at once, the user asked).
    pub fn kick(&self, now: bool) {
        let _ = self.kick.send(now);
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// The phone changed notes here since the last ask.
    pub fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> (PathBuf, PathBuf) {
        let d = std::env::temp_dir().join(format!("memrium-notes-sync-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("pc")).unwrap();
        fs::create_dir_all(d.join("phone")).unwrap();
        (d.join("pc"), d.join("phone"))
    }

    /// Change a file so that its time surely differs from what was seen (filesystems keep coarse times).
    fn touch(p: &Path, text: &str) {
        std::thread::sleep(std::time::Duration::from_millis(15));
        fs::write(p, text).unwrap();
        let f = fs::File::options().write(true).open(p).unwrap();
        let t = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        f.set_modified(t).unwrap();
    }

    #[test]
    fn notes_travel_both_ways_and_a_double_change_is_kept_twice() {
        let (pc, phone) = temp("both");
        fs::create_dir_all(pc.join("Work/.attachments")).unwrap();
        fs::write(pc.join("A.md"), "# A").unwrap();
        fs::write(pc.join("Work/B.md"), "# B").unwrap();
        fs::write(pc.join("Work/.attachments/p.png"), "png").unwrap();
        fs::create_dir_all(pc.join(".trash")).unwrap();
        fs::write(pc.join(".trash/Old.md"), "# Old").unwrap();
        let r = sync(&pc, &phone, "Phone");
        assert_eq!((r.sent, r.got, r.error.clone()), (3, 0, None));
        assert!(phone.join("Work/.attachments/p.png").exists());
        assert!(!phone.join(".trash").exists());
        // nothing changed: nothing to do
        assert_eq!(sync(&pc, &phone, "Phone").sent, 0);
        // a note written on the phone comes here; one changed here goes there
        touch(&phone.join("C.md"), "# C from the phone");
        touch(&pc.join("A.md"), "# A changed");
        let r = sync(&pc, &phone, "Phone");
        assert_eq!((r.sent, r.got), (1, 1));
        assert_eq!(fs::read_to_string(pc.join("C.md")).unwrap(), "# C from the phone");
        assert_eq!(fs::read_to_string(phone.join("A.md")).unwrap(), "# A changed");
        // changed on both sides
        touch(&phone.join("A.md"), "# A phone");
        touch(&pc.join("A.md"), "# A pc");
        let r = sync(&pc, &phone, "Phone");
        assert_eq!(r.conflicts, 1);
        assert_eq!(fs::read_to_string(pc.join("A.md")).unwrap(), "# A pc");
        assert_eq!(fs::read_to_string(pc.join("A (phone).md")).unwrap(), "# A phone");
        sync(&pc, &phone, "Phone");
        assert!(phone.join("A (phone).md").exists());
        // deleted on the phone: deleted here; deleted here: deleted there
        fs::remove_file(phone.join("C.md")).unwrap();
        fs::remove_file(pc.join("Work/B.md")).unwrap();
        fs::remove_file(pc.join("Work/.attachments/p.png")).unwrap();
        let r = sync(&pc, &phone, "Phone");
        assert_eq!((r.removed_here, r.removed_there), (1, 2));
        assert!(!pc.join("C.md").exists());
        assert!(!phone.join("Work/B.md").exists());
        assert!(last_sync(&pc, "Phone").is_some());
        let _ = fs::remove_dir_all(pc.parent().unwrap());
    }
}
