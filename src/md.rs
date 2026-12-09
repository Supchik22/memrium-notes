//! The Markdown the notes are kept in, read the way the editor shows it: what kind of block each line is (a heading, a
//! list item, a checklist item, a picture...) and the inline spans in it (bold, italic, struck through, highlighted,
//! code, links, `#tags`). The text is never rewritten by reading it: every span knows the characters of the line it
//! covers, so the editor can hide the marks (`**`, `- [ ] `) and still put the caret in the right place.

/// What one line of a note is.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Plain,
    /// `#`, `##`, `###` (more are shown as `###`)
    Heading(u8),
    /// `- `, `* `, `+ `
    Bullet,
    /// `1. `
    Number(u32),
    /// `- [ ] ` / `- [x] `
    Check(bool),
    /// `> `
    Quote,
    /// `---`
    Rule,
    /// a line of a fenced code block (the fences themselves included)
    Code,
    /// `![alt](path)` alone on its line
    Image(String),
    /// `[name](path)` alone on its line, with a path that is not a web address: an attached file
    File(String, String),
}

/// A line as the editor sees it: its kind, how deep it is indented (list levels), and how many characters at its
/// start are marks that are drawn as something else (the bullet, the box, the `#`), never as text.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub block: Block,
    pub indent: usize,
    pub prefix: usize,
}

impl Line {
    pub fn is_list(&self) -> bool {
        matches!(self.block, Block::Bullet | Block::Number(_) | Block::Check(_))
    }
}

/// Every line of a document, read with the fenced code blocks in mind.
pub fn lines(text: &[String]) -> Vec<Line> {
    let mut out = Vec::with_capacity(text.len());
    let mut fenced = false;
    for l in text {
        if l.trim_start().starts_with("```") {
            fenced = !fenced;
            out.push(Line { block: Block::Code, indent: 0, prefix: 0 });
        } else if fenced {
            out.push(Line { block: Block::Code, indent: 0, prefix: 0 });
        } else {
            out.push(line(l));
        }
    }
    out
}

/// One line, out of any code block.
pub fn line(s: &str) -> Line {
    let chars: Vec<char> = s.chars().collect();
    let spaces = chars.iter().take_while(|c| **c == ' ').count();
    let tabs = chars.iter().take_while(|c| **c == '\t').count();
    let lead = spaces.max(tabs);
    let indent = if tabs > 0 { tabs } else { spaces / 2 }.min(8);
    let rest: String = chars[lead..].iter().collect();
    let plain = Line { block: Block::Plain, indent: 0, prefix: 0 };
    // a heading only at the left edge
    if lead == 0 {
        let hashes = rest.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && rest.chars().nth(hashes) == Some(' ') {
            return Line { block: Block::Heading(hashes.min(3) as u8), indent: 0, prefix: hashes + 1 };
        }
        if rest.trim_end().len() >= 3 && rest.trim_end().chars().all(|c| c == '-') {
            return Line { block: Block::Rule, indent: 0, prefix: 0 };
        }
        if let Some(b) = picture_or_file(&rest) {
            return Line { block: b, indent: 0, prefix: 0 };
        }
    }
    for bullet in ["- ", "* ", "+ "] {
        if let Some(after) = rest.strip_prefix(bullet) {
            for (mark, done) in [("[ ] ", false), ("[x] ", true), ("[X] ", true)] {
                if after.starts_with(mark) {
                    return Line { block: Block::Check(done), indent, prefix: lead + 6 };
                }
            }
            // "- [ ]" with nothing after it yet
            if after == "[ ]" || after == "[x]" || after == "[X]" {
                return Line { block: Block::Check(after != "[ ]"), indent, prefix: lead + 5 };
            }
            return Line { block: Block::Bullet, indent, prefix: lead + 2 };
        }
    }
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..=4).contains(&digits) && rest[digits..].starts_with(". ") {
        let n = rest[..digits].parse().unwrap_or(1);
        return Line { block: Block::Number(n), indent, prefix: lead + digits + 2 };
    }
    if lead == 0 {
        if rest.starts_with("> ") {
            return Line { block: Block::Quote, indent: 0, prefix: 2 };
        }
        if rest == ">" {
            return Line { block: Block::Quote, indent: 0, prefix: 1 };
        }
    }
    plain
}

/// `![alt](path)` or `[name](path)` (a file, not a web page) that is the whole line.
fn picture_or_file(s: &str) -> Option<Block> {
    let s = s.trim_end();
    let image = s.starts_with("![");
    let body = if image { &s[1..] } else { s };
    if !body.starts_with('[') || !body.ends_with(')') {
        return None;
    }
    let close = body.find("](")?;
    let name = &body[1..close];
    let path = &body[close + 2..body.len() - 1];
    if path.is_empty() || path.contains(' ') && !path.starts_with('<') {
        return None;
    }
    let path = path.trim_start_matches('<').trim_end_matches('>').to_string();
    if image {
        Some(Block::Image(path))
    } else if path.contains("://") || path.starts_with("mailto:") {
        None
    } else {
        Some(Block::File(name.to_string(), path))
    }
}

/// How a run of text looks.
pub mod style {
    pub const BOLD: u8 = 1;
    pub const ITALIC: u8 = 2;
    pub const STRIKE: u8 = 4;
    pub const CODE: u8 = 8;
    pub const MARK: u8 = 16;
    pub const TAG: u8 = 32;
    pub const LINK: u8 = 64;
}

/// A run of a line: characters `start..end` (char indices into the whole line), how they look, and whether they are
/// marks (`**`, the `](url)` of a link) that are shown only while the caret is on the line.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub style: u8,
    pub mark: bool,
}

/// The spans of `s` from character `from` on (after the block's prefix). Code lines are one span.
pub fn spans(s: &str, from: usize, code: bool) -> Vec<Span> {
    let chars: Vec<char> = s.chars().collect();
    let from = from.min(chars.len());
    let mut out = Vec::new();
    if code {
        if from < chars.len() {
            out.push(Span { start: from, end: chars.len(), style: style::CODE, mark: false });
        }
        return out;
    }
    inline(&chars, from, chars.len(), 0, &mut out);
    out
}

fn push(out: &mut Vec<Span>, start: usize, end: usize, style: u8, mark: bool) {
    if end <= start {
        return;
    }
    // runs of the same look join up
    if let Some(last) = out.last_mut() {
        if last.end == start && last.style == style && last.mark == mark {
            last.end = end;
            return;
        }
    }
    out.push(Span { start, end, style, mark });
}

/// Where a run opened at `i` by `delim` closes (the index of the closing delimiter), within `to`.
fn closing(c: &[char], i: usize, to: usize, delim: &[char]) -> Option<usize> {
    let open = i + delim.len();
    if open >= to || c[open].is_whitespace() {
        return None;
    }
    let mut j = open + 1;
    while j + delim.len() <= to {
        if c[j..j + delim.len()] == *delim && !c[j - 1].is_whitespace() {
            // `**` inside `*...*` must not close an italic early
            let longer = delim.len() == 1 && j + 1 < to && c[j + 1] == delim[0];
            if !longer {
                return Some(j);
            }
            j += 2;
            continue;
        }
        j += 1;
    }
    None
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn inline(c: &[char], from: usize, to: usize, st: u8, out: &mut Vec<Span>) {
    let mut i = from;
    let mut plain = from;
    while i < to {
        let ch = c[i];
        let prev_word = i > 0 && word_char(c[i - 1]);
        // a pair of delimiters round some text
        let pairs: [(&[char], u8); 6] = [(&['*', '*'], style::BOLD), (&['_', '_'], style::BOLD), (&['~', '~'], style::STRIKE), (&['=', '='], style::MARK), (&['*'], style::ITALIC), (&['_'], style::ITALIC)];
        let mut took = false;
        if ch == '`' {
            if let Some(j) = (i + 1..to).find(|&j| c[j] == '`').filter(|&j| j > i + 1) {
                push(out, plain, i, st, false);
                push(out, i, i + 1, st, true);
                push(out, i + 1, j, st | style::CODE, false);
                push(out, j, j + 1, st, true);
                i = j + 1;
                plain = i;
                continue;
            }
        }
        for (delim, flag) in pairs {
            if c[i..to.min(i + delim.len())] != *delim {
                continue;
            }
            // `snake_case` and `2*3*4` are not italic
            if delim[0] == '_' && prev_word {
                continue;
            }
            if let Some(j) = closing(c, i, to, delim) {
                if delim[0] == '_' && j + delim.len() < to && word_char(c[j + delim.len()]) {
                    continue;
                }
                let n = delim.len();
                push(out, plain, i, st, false);
                push(out, i, i + n, st, true);
                inline(c, i + n, j, st | flag, out);
                push(out, j, j + n, st, true);
                i = j + n;
                plain = i;
                took = true;
                break;
            }
        }
        if took {
            continue;
        }
        // a link to another note: [[Title]]
        if ch == '[' && i + 1 < to && c[i + 1] == '[' {
            if let Some(end) = (i + 2..to.saturating_sub(1)).find(|&j| c[j] == ']' && c[j + 1] == ']').filter(|&j| j > i + 2) {
                push(out, plain, i, st, false);
                push(out, i, i + 2, st, true);
                push(out, i + 2, end, st | style::LINK, false);
                push(out, end, end + 2, st, true);
                i = end + 2;
                plain = i;
                continue;
            }
        }
        // a link: [text](address)
        if ch == '[' {
            if let Some(mid) = (i + 1..to).find(|&j| c[j] == ']').filter(|&j| j + 1 < to && c[j + 1] == '(') {
                if let Some(end) = (mid + 2..to).find(|&j| c[j] == ')') {
                    push(out, plain, i, st, false);
                    push(out, i, i + 1, st, true);
                    push(out, i + 1, mid, st | style::LINK, false);
                    push(out, mid, end + 1, st, true);
                    i = end + 1;
                    plain = i;
                    continue;
                }
            }
        }
        // a #tag: after a space or at the start, a word that is not only digits
        if ch == '#' && !prev_word && (i == 0 || c[i - 1].is_whitespace() || c[i - 1] == '(') {
            let end = (i + 1..to).find(|&j| !(word_char(c[j]) || c[j] == '-' || c[j] == '/')).unwrap_or(to);
            if end > i + 1 && c[i + 1..end].iter().any(|ch| !ch.is_ascii_digit()) {
                push(out, plain, i, st, false);
                push(out, i, end, st | style::TAG, false);
                i = end;
                plain = i;
                continue;
            }
        }
        // a bare web address
        if (ch == 'h') && !prev_word {
            let rest: String = c[i..to.min(i + 8)].iter().collect();
            if rest.starts_with("https://") || rest.starts_with("http://") {
                let end = (i..to).find(|&j| c[j].is_whitespace()).unwrap_or(to);
                push(out, plain, i, st, false);
                push(out, i, end, st | style::LINK, false);
                i = end;
                plain = i;
                continue;
            }
        }
        i += 1;
    }
    push(out, plain, to, st, false);
}

/// The `#tags` of a text (without the `#`, lower case, each once).
pub fn tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut fenced = false;
    for l in text.lines() {
        if l.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let info = line(l);
        if matches!(info.block, Block::Heading(_) | Block::Image(_) | Block::File(..)) {
            continue;
        }
        let chars: Vec<char> = l.chars().collect();
        for s in spans(l, info.prefix, false) {
            if s.style & style::TAG != 0 && s.style & style::CODE == 0 {
                let t: String = chars[s.start + 1..s.end].iter().collect::<String>().to_lowercase();
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
    }
    out
}

/// A line as plain words: the marks taken out (for titles, previews and search).
pub fn plain_text(s: &str) -> String {
    let info = line(s);
    match &info.block {
        Block::Image(_) => return String::new(),
        Block::File(name, _) => return name.clone(),
        Block::Rule => return String::new(),
        _ => {}
    }
    let chars: Vec<char> = s.chars().collect();
    spans(s, info.prefix, false).iter().filter(|sp| !sp.mark).map(|sp| chars[sp.start..sp.end].iter().collect::<String>()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_read_from_their_marks() {
        assert_eq!(line("# Title").block, Block::Heading(1));
        assert_eq!(line("# Title").prefix, 2);
        assert_eq!(line("### Sub").block, Block::Heading(3));
        assert_eq!(line("#tag").block, Block::Plain);
        assert_eq!(line("- milk").block, Block::Bullet);
        assert_eq!(line("  - milk").indent, 1);
        assert_eq!(line("  - milk").prefix, 4);
        assert_eq!(line("- [ ] bread").block, Block::Check(false));
        assert_eq!(line("- [x] bread").block, Block::Check(true));
        assert_eq!(line("- [x] bread").prefix, 6);
        assert_eq!(line("12. twelve").block, Block::Number(12));
        assert_eq!(line("12. twelve").prefix, 4);
        assert_eq!(line("> said").block, Block::Quote);
        assert_eq!(line("---").block, Block::Rule);
        assert_eq!(line("![](.attachments/a.png)").block, Block::Image(".attachments/a.png".into()));
        assert_eq!(line("[report.pdf](.attachments/report.pdf)").block, Block::File("report.pdf".into(), ".attachments/report.pdf".into()));
        assert_eq!(line("[site](https://x.org)").block, Block::Plain);
    }

    #[test]
    fn spans_know_their_marks() {
        let s = "a **bold** and *it* `c`";
        let sp = spans(s, 0, false);
        let shown: String = sp.iter().filter(|x| !x.mark).map(|x| s.chars().skip(x.start).take(x.end - x.start).collect::<String>()).collect();
        assert_eq!(shown, "a bold and it c");
        assert!(sp.iter().any(|x| x.style == style::BOLD && !x.mark));
        assert!(sp.iter().any(|x| x.style == style::ITALIC && !x.mark));
        assert!(sp.iter().any(|x| x.style == style::CODE));
        // every character is covered once, in order
        let mut at = 0;
        for x in &sp {
            assert_eq!(x.start, at);
            at = x.end;
        }
        assert_eq!(at, s.chars().count());
        assert!(spans("snake_case_name", 0, false).iter().all(|x| x.style == 0));
        assert!(spans("2 * 3 * 4", 0, false).iter().all(|x| x.style == 0));
    }

    #[test]
    fn a_double_bracket_is_a_link_to_a_note() {
        let sp = spans("see [[Weekend in Lviv]] now", 0, false);
        let link = sp.iter().find(|s| s.style & style::LINK != 0 && !s.mark).expect("a link span");
        assert_eq!((link.start, link.end), (6, 21));
        assert!(sp.iter().filter(|s| s.mark).count() == 2, "the brackets are marks");
        // an ordinary link and a lone bracket are not it
        assert!(spans("[a](b) [c", 0, false).iter().all(|s| s.start != 2 || s.end != 3 || s.mark || s.style & style::LINK != 0));
    }

    #[test]
    fn tags_are_found_outside_headings_and_code() {
        let text = "# Shopping #notatag\nBuy #food and #home-stuff, not #123\n```\n#code\n```\n- [ ] #todo";
        assert_eq!(tags(text), vec!["food", "home-stuff", "todo"]);
        assert_eq!(plain_text("- [ ] **Buy** milk"), "Buy milk");
    }
}
