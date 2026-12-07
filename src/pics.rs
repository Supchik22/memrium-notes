//! Pictures in notes, decoded on threads of their own and kept while the program runs (each at most `MAX` px on its
//! long side; the list's thumbnails are the same pictures drawn small).

use chebrium::app::{channel, Inbox, Outbox, Waker};
use chebrium::picture::Pic;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX: u32 = 1600;

enum Slot {
    Loading,
    Ready(Arc<Pic>),
    Failed,
}

pub struct Pics {
    slots: HashMap<PathBuf, Slot>,
    out: Outbox<(PathBuf, Option<Pic>)>,
    inbox: Inbox<(PathBuf, Option<Pic>)>,
    /// decode at once instead of on a thread (tests, so a picture is there in the first frame)
    pub at_once: bool,
}

fn decode(p: &Path) -> Option<Pic> {
    let img = image::open(p).ok()?;
    let img = if img.width() > MAX || img.height() > MAX { img.resize(MAX, MAX, image::imageops::FilterType::Triangle) } else { img };
    let rgba = img.to_rgba8();
    Some(Pic::from_rgba(rgba.width(), rgba.height(), rgba.as_raw()))
}

impl Pics {
    pub fn new() -> Pics {
        let (out, inbox) = channel();
        Pics { slots: HashMap::new(), out, inbox, at_once: false }
    }

    pub fn connect(&self, waker: Waker) {
        self.inbox.connect(waker);
    }

    /// The picture at `p`, once it is decoded (asking for it the first time starts the decoding).
    pub fn get(&mut self, p: &Path) -> Option<Arc<Pic>> {
        match self.slots.get(p) {
            Some(Slot::Ready(pic)) => return Some(pic.clone()),
            Some(_) => return None,
            None => {}
        }
        if self.at_once {
            let slot = decode(p).map_or(Slot::Failed, |pic| Slot::Ready(Arc::new(pic)));
            self.slots.insert(p.to_path_buf(), slot);
            return self.get(p);
        }
        self.slots.insert(p.to_path_buf(), Slot::Loading);
        let out = self.out.clone();
        let path = p.to_path_buf();
        std::thread::spawn(move || {
            let pic = decode(&path);
            out.send((path, pic));
        });
        None
    }

    /// Could not be read (not a picture, gone).
    pub fn failed(&self, p: &Path) -> bool {
        matches!(self.slots.get(p), Some(Slot::Failed))
    }

    /// Take the pictures decoded since the last frame; true when there were any.
    pub fn poll(&mut self) -> bool {
        let got = self.inbox.drain();
        let any = !got.is_empty();
        for (p, pic) in got {
            self.slots.insert(p, pic.map_or(Slot::Failed, |pic| Slot::Ready(Arc::new(pic))));
        }
        any
    }

    /// Something is still being decoded.
    pub fn waiting(&self) -> bool {
        self.slots.values().any(|s| matches!(s, Slot::Loading))
    }

    /// Forget a picture (its file was replaced).
    pub fn forget(&mut self, p: &Path) {
        self.slots.remove(p);
    }
}
