use super::*;
use chebrium::canvas::Canvas;
use chebrium::soft::{Gfx, SoftDraw};
use chebrium::style::Style;
use chebrium::ui::State;
use std::time::SystemTime;

const W: usize = 1100;
const H: usize = 700;

/// A notes folder with a few notes of every kind, of different ages.
fn sample(tag: &str) -> PathBuf {
    std::env::remove_var("WAYLAND_DISPLAY");
    let root = std::env::temp_dir().join(format!("memrium-notes-app-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Home")).unwrap();
    std::fs::create_dir_all(root.join("Travel/.attachments")).unwrap();
    std::fs::create_dir_all(root.join("Work")).unwrap();
    // a picture: a sunset of a gradient with a sun
    let pic = image::RgbaImage::from_fn(640, 400, |x, y| {
        let t = y as f32 / 400.0;
        let (dx, dy) = (x as f32 - 420.0, y as f32 - 250.0);
        if dx * dx + dy * dy < 60.0 * 60.0 && y < 300 {
            return image::Rgba([255, 214, 120, 255]);
        }
        if y > 300 {
            return image::Rgba([(40.0 + 30.0 * t) as u8, (60.0 + 20.0 * t) as u8, (110.0 + 40.0 * t) as u8, 255]);
        }
        image::Rgba([(250.0 - 40.0 * t) as u8, (140.0 - 60.0 * t) as u8, (90.0 + 60.0 * t) as u8, 255])
    });
    pic.save(root.join("Travel/.attachments/sunset.png")).unwrap();
    std::fs::write(root.join("Travel/.attachments/tickets.pdf"), vec![0u8; 182_000]).unwrap();
    let notes: [(&str, &str, u64); 5] = [
        (
            "Travel/Weekend in Lviv.md",
            "# Weekend in Lviv\n\nTrain leaves at **7:40** from platform 3. Coffee at the old market, then a walk to the High Castle for the ==sunset==. #travel #lviv\n\n## To pack\n- [x] Tickets\n- [x] Charger\n- [ ] Rain jacket\n- [ ] Camera, *the small one*\n\n![sunset](.attachments/sunset.png)\n\n### Plan\n1. Rynok Square\n2. Lychakiv cemetery\n   - the ~~old~~ main gate\n3. Dinner at Baczewski\n\n> The best views are from the tower at golden hour.\n\n[tickets.pdf](.attachments/tickets.pdf)\n\nMore at https://lviv.travel and `booking 4471`.\n",
            0,
        ),
        ("Home/Shopping list.md", "# Shopping list\n- [ ] Milk\n- [x] Bread\n- [ ] **Coffee** beans #groceries\n- [ ] Apples\n", 1),
        ("Ideas.md", "# Ideas\nA desk widget that shows the train times #ideas\n\nNotes app: tables, drawing, links between notes. See [[Weekend in Lviv]] and [[Shopping list]].\n", 3),
        ("Work/Standup.md", "# Standup\n- Sync with phone works over Link\n- Ship the notes app\n#work\n", 9),
        ("Home/Recipes.md", "# Borscht\nBeets, cabbage, potatoes, carrots, onion, a little vinegar.\n```\n1 h on low heat\n```\n", 40),
    ];
    let now = SystemTime::now();
    for (path, text, days) in notes {
        let p = root.join(path);
        std::fs::write(&p, text).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(now - Duration::from_secs(days * 86_400 + 600)).unwrap();
    }
    root
}

struct Rig {
    app: Notes,
    state: State,
    gfx: Gfx,
    host: Host,
    dark: bool,
    buf: Vec<u8>,
}

impl Rig {
    fn new(root: PathBuf, dark: bool) -> Rig {
        let mut app = Notes::new(root, false);
        app.pics.at_once = true;
        let mut host = Host::default();
        host.activated = true;
        Rig { app, state: State::default(), gfx: Gfx::new(), host, dark, buf: Vec::new() }
    }

    fn frame(&mut self) {
        let mut buf = vec![0u8; W * H * 4];
        for (i, px) in buf.chunks_exact_mut(4).enumerate() {
            let (x, y) = ((i % W) as f32 / W as f32, (i / W) as f32 / H as f32);
            let (r, g, b) = if self.dark { (0.10 + 0.10 * x, 0.12 + 0.08 * y, 0.22 + 0.12 * (1.0 - x)) } else { (0.62 + 0.25 * x, 0.74 + 0.1 * y, 0.95 - 0.1 * x) };
            px.copy_from_slice(&[(b * 255.0) as u8, (g * 255.0) as u8, (r * 255.0) as u8, 255]);
        }
        let mut canvas = Canvas::new(&mut buf, W, H);
        let mut painter = SoftDraw::new(&mut canvas, &mut self.gfx);
        let dt = self.state.begin_frame();
        let mut ui = Ui::new(&mut painter, &mut self.state, Style::new(self.dark, [0.95, 0.68, 0.10]), dt);
        let held = chrome::strip_begin(&mut ui, &mut self.host);
        self.app.draw(&mut ui, [W as f32, H as f32], &mut self.host);
        if let Some(id) = chrome::strip_end(&mut ui, &mut self.host, held, [W as f32, H as f32]) {
            self.app.menu_action(id, &mut self.host);
        }
        let seen = ui.edit_seen;
        self.state.end_frame(seen);
        self.buf = buf;
    }

    fn settle(&mut self, n: usize) {
        for _ in 0..n {
            std::thread::sleep(Duration::from_millis(16));
            self.frame();
        }
    }

    fn click(&mut self, p: [f32; 2]) {
        self.state.pointer_move(p);
        self.frame();
        self.state.pointer_down(p);
        self.frame();
        self.state.pointer_up();
        self.frame();
    }

    fn key(&mut self, keysym: Keysym, utf8: Option<&str>, ctrl: bool, raw_code: u32) {
        let ev = KeyEvent { time: 0, raw_code, keysym, utf8: utf8.map(str::to_string) };
        let m = Modifiers { ctrl, ..Default::default() };
        self.app.raw_key(&ev, &m, 0, &mut self.host);
        self.frame();
    }

    fn typ(&mut self, s: &str) {
        for c in s.chars() {
            self.key(Keysym::from_char(c), Some(&c.to_string()), false, 0);
        }
    }

    fn shot(&self, name: &str) {
        let Ok(dir) = std::env::var("NOTES_SHOTS") else { return };
        let mut rgba = self.buf.clone();
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        image::save_buffer(PathBuf::from(dir).join(name), &rgba, W as u32, H as u32, image::ColorType::Rgba8).unwrap();
    }
}

#[test]
fn the_window_shows_folders_the_list_and_the_note_in_both_looks() {
    let root = sample("look");
    for dark in [false, true] {
        let mut r = Rig::new(root.clone(), dark);
        r.settle(3);
        // the newest note is open, with its picture
        assert_eq!(r.app.open.as_deref(), Some(root.join("Travel/Weekend in Lviv.md").as_path()));
        assert_eq!(r.app.shown.len(), 5);
        assert!(r.buf.iter().any(|&b| b != 0));
        r.shot(if dark { "notes-dark.png" } else { "notes-light.png" });
        // a pinned note goes to the top under its own header
        if !dark {
            let ideas = root.join("Ideas.md");
            r.app.store.toggle_pin(&ideas);
            r.app.refilter();
            r.settle(2);
            assert!(matches!(&r.app.rows[0], Row::Head(h) if h == "Pinned"));
            r.shot("notes-pinned.png");
            r.app.store.toggle_pin(&ideas);
            r.app.refilter();
            r.settle(2);
        }
        // the editor with the caret in the checklist: its marks show
        r.click([760.0, 300.0]);
        r.settle(2);
        assert_eq!(r.app.focus, Focus::Editor);
        r.shot(if dark { "notes-editing-dark.png" } else { "notes-editing-light.png" });
        // the rest of the note: numbered items, a quote, a file, code
        r.app.ed.as_mut().unwrap().scroll = 560.0;
        r.settle(30);
        r.shot(if dark { "notes-lower-dark.png" } else { "notes-lower-light.png" });
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn typing_writes_the_note_and_names_it_after_its_title() {
    let root = sample("type");
    let mut r = Rig::new(root.clone(), false);
    r.settle(2);
    r.key(Keysym::n, Some("n"), true, 49);
    assert_eq!(r.app.focus, Focus::Editor);
    r.typ("Groceries");
    r.key(Keysym::Return, Some("\r"), false, 0);
    r.key(Keysym::L, Some("L"), true, 38);
    // (Ctrl+Shift+L wants Shift: set the line by the menu's command instead)
    r.app.command(cmd::CHECKLIST, &mut r.host);
    r.typ("eggs");
    r.key(Keysym::Return, Some("\r"), false, 0);
    r.typ("tea");
    r.app.save_now();
    let p = root.join("Groceries.md");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "# Groceries\n- [ ] eggs\n- [ ] tea\n");
    assert_eq!(r.app.open.as_deref(), Some(p.as_path()));
    assert_eq!(r.app.store.notes.iter().filter(|n| n.title == "Groceries").count(), 1);
    r.settle(2);
    r.shot("notes-new.png");
    // a note left empty is not kept
    r.key(Keysym::n, Some("n"), true, 49);
    let empty = r.app.open.clone().unwrap();
    assert!(empty.exists());
    r.click([400.0, 140.0]);
    r.settle(1);
    assert!(!empty.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_box_ticks_with_a_click_and_search_and_tags_narrow_the_list() {
    let root = sample("tick");
    let mut r = Rig::new(root.clone(), false);
    r.settle(2);
    let home = root.join("Home/Shopping list.md");
    r.app.open_note(&home);
    r.settle(2);
    // the first box ("Milk") is the second line; find where it was drawn: the editor's column is centred
    let area = r.app.editor_rect;
    let width = (area[2] - 56.0 - widgets::BAR_ZONE).clamp(120.0, 740.0);
    let left = area[0] + ((area[2] - width) / 2.0).max(28.0);
    // the title (26 px, 10 above, rows of 34) then the first item's row
    let y = area[1] + 44.0 + 10.0 + 34.0 + 2.0 + 2.0 + 23.0 / 2.0;
    r.click([left + 9.0, y]);
    r.app.save_now();
    assert!(std::fs::read_to_string(&home).unwrap().contains("- [x] Milk"), "{}", std::fs::read_to_string(&home).unwrap());
    // search
    r.app.query = "borscht".into();
    r.app.refilter();
    assert_eq!(r.app.shown.len(), 1);
    r.app.query.clear();
    r.app.go(Place::Tag("travel".into()));
    assert_eq!(r.app.shown.len(), 1);
    r.app.go(Place::Folder("Home".into()));
    assert_eq!(r.app.shown.len(), 2);
    // deleting goes to Recently Deleted
    r.app.delete_note(&home);
    assert_eq!(r.app.shown.len(), 1);
    r.app.go(Place::Trash);
    assert_eq!(r.app.shown.len(), 1);
    r.settle(2);
    r.shot("notes-trash.png");
    let _ = std::fs::remove_dir_all(&root);
}
