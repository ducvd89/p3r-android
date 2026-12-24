//! Makes a guide of the schedule kind from the walkthrough's web page, which the player's own device loads.
//!
//! The page is a paragraph for each date, then a list: a time of day with the list of what to do in it.
//! Coloured words are the ones the guide shows in red. The page's text goes nowhere but into the player's file.

use super::order;
use crate::{game, second, wire};
use std::collections::BTreeSet;
use std::fmt::Write as _;

#[derive(Default)]
struct Action {
    text: String,
    highlight: Vec<String>,
}

#[derive(Default)]
struct Period {
    time: String,
    actions: Vec<Action>,
}

struct Entry {
    label: String,
    /// The first day and, when several share the entry, the last ("MM-DD").
    from: String,
    to: Option<String>,
    periods: Vec<Period>,
}

/// A line of text being read: runs of white space are one space.
#[derive(Default)]
struct Line {
    text: String,
    gap: bool,
    /// Where each open colour or other span began; None is a span without a colour.
    spans: Vec<Option<usize>>,
    coloured: Vec<(usize, usize)>,
    /// Where the bold words the line starts with end.
    bold: usize,
    bold_open: bool,
}

impl Line {
    fn push(&mut self, raw: &str) {
        for c in decode(raw).chars() {
            if c.is_whitespace() {
                self.gap = true;
                continue;
            }
            if self.gap && !self.text.is_empty() {
                self.text.push(' ');
            }
            self.gap = false;
            self.text.push(c);
        }
    }

    fn span(&mut self, coloured: bool) {
        self.spans.push(coloured.then_some(self.text.len()));
    }

    fn end_span(&mut self) {
        if let Some(Some(from)) = self.spans.pop() {
            self.coloured.push((from, self.text.len()));
        }
    }

    fn strong(&mut self, open: bool) {
        if open {
            self.bold_open = self.text.is_empty();
        } else if std::mem::take(&mut self.bold_open) {
            self.bold = self.text.len();
        }
    }

    /// What was read, without its first `skip` bytes.
    fn action(&self, skip: usize) -> Action {
        let text = self.text[skip..].trim_start_matches([':', ' ', '–', '-']).trim();
        let mut highlight: Vec<String> = Vec::new();
        for &(from, to) in &self.coloured {
            let words = self.text.get(from.max(skip)..to).unwrap_or("").trim().to_string();
            if !words.is_empty() && !highlight.contains(&words) {
                highlight.push(words);
            }
        }
        Action { text: text.to_string(), highlight }
    }
}

const NAMED: [(&str, &str); 14] = [
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", " "),
    ("ndash", "–"),
    ("mdash", "—"),
    ("lsquo", "‘"),
    ("rsquo", "’"),
    ("ldquo", "“"),
    ("rdquo", "”"),
    ("hellip", "…"),
    ("eacute", "é"),
];

fn decode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.char_indices().take(12).find(|&(_, c)| c == ';').map(|(i, _)| i);
        let known = end.and_then(|end| entity(&rest[1..end]).map(|s| (end, s)));
        match known {
            Some((end, s)) => {
                out.push_str(&s);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<String> {
    if let Some(n) = name.strip_prefix('#') {
        let code = match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => n.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| *c != '\0').map(String::from);
    }
    NAMED.iter().find(|(n, _)| *n == name).map(|(_, s)| s.to_string())
}

/// "M/D" at the start of a text, as "MM-DD", and what follows it.
fn leading_date(text: &str) -> Option<(String, &str)> {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let m = digits(text);
    let rest = text.get(m..)?.strip_prefix('/')?;
    let d = digits(rest);
    if !(1..=2).contains(&m) || !(1..=2).contains(&d) {
        return None;
    }
    let day = format!("{:02}-{:02}", text[..m].parse::<u32>().ok()?, rest[..d].parse::<u32>().ok()?);
    (order(&day) >= 0).then_some((day, &rest[d..]))
}

fn entry(text: &str) -> Option<Entry> {
    let (from, rest) = leading_date(text)?;
    let to = rest.char_indices().filter(|(_, c)| c.is_ascii_digit()).find_map(|(i, _)| leading_date(&rest[i..])).map(|(d, _)| d);
    Some(Entry { label: text.to_string(), from, to, periods: Vec::new() })
}

fn is_time(text: &str) -> bool {
    const TIMES: [&str; 9] =
        ["early morning", "morning", "lunchtime", "afternoon", "after school", "daytime", "evening", "late night", "dark hour"];
    TIMES.contains(&text.trim_end_matches(':').to_lowercase().as_str())
}

/// A heading of a list is a time of day; anything longer is something to do.
const LONGEST_TIME: usize = 24;

#[derive(Default)]
struct Reader {
    entries: Vec<Entry>,
    author: String,
    line: Line,
    lists: usize,
    /// Paragraphs since the last list: the ones after the last day are the page's own words, not the day's.
    loose: Vec<Action>,
}

impl Reader {
    fn time(&mut self, time: &str) {
        if let Some(e) = self.entries.last_mut() {
            e.periods.push(Period { time: time.trim_end_matches(':').trim().to_string(), actions: Vec::new() });
        }
    }

    fn act(&mut self, action: Action) {
        let Some(e) = self.entries.last_mut() else { return };
        if action.text.is_empty() {
            return;
        }
        if e.periods.is_empty() {
            e.periods.push(Period::default());
        }
        if let Some(p) = e.periods.last_mut() {
            p.actions.push(action);
        }
    }

    fn settle(&mut self) {
        for a in std::mem::take(&mut self.loose) {
            if is_time(&a.text) {
                self.time(&a.text);
            } else {
                self.act(a);
            }
        }
    }

    /// The line read so far is over; `heads` when a list opens under it.
    fn flush(&mut self, heads: bool) {
        let line = std::mem::take(&mut self.line);
        if line.text.is_empty() {
            return;
        }
        match self.lists {
            0 => self.paragraph(&line),
            1 => {
                self.settle();
                let head = if line.bold > 0 {
                    line.bold
                } else if heads {
                    line.text.len()
                } else {
                    0
                };
                if head > 0 && line.text[..head].chars().count() <= LONGEST_TIME {
                    self.time(&line.text[..head]);
                    self.act(line.action(head));
                } else {
                    self.act(line.action(0));
                }
            }
            _ => self.act(line.action(0)),
        }
    }

    fn paragraph(&mut self, line: &Line) {
        if let Some(e) = entry(&line.text) {
            self.settle();
            self.entries.push(e);
        } else if self.entries.is_empty() {
            if let Some(by) = line.text.strip_prefix("Text by ") {
                self.author = by.split([',', '.', '(']).next().unwrap_or("").trim().to_string();
            }
        } else {
            self.loose.push(line.action(0));
        }
    }

    fn tag(&mut self, name: &str, closes: bool, attributes: &str) {
        match name {
            "ul" | "ol" => {
                self.flush(!closes);
                self.lists = if closes { self.lists.saturating_sub(1) } else { self.lists + 1 };
            }
            "li" | "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.flush(false),
            "br" => self.line.gap = true,
            "strong" | "b" => self.line.strong(!closes),
            "span" | "font" if closes => self.line.end_span(),
            "span" | "font" => self.line.span(attributes.contains("color")),
            _ => {}
        }
    }
}

/// The article of the page: from where its text starts to where it ends (comments follow it).
fn article(html: &str) -> &str {
    let from = html.find("entry-content").and_then(|at| html[at..].find('>').map(|end| at + end + 1)).unwrap_or(0);
    let body = &html[from..];
    let to = ["</article", "<footer", "id=\"comments\""].iter().filter_map(|end| body.find(end)).min().unwrap_or(body.len());
    &body[..to]
}

fn read(html: &str) -> Reader {
    let mut r = Reader::default();
    let mut rest = article(html);
    while let Some(at) = rest.find('<') {
        r.line.push(&rest[..at]);
        rest = &rest[at..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let Some(end) = rest.find('>') else {
            rest = "";
            break;
        };
        let inside = &rest[1..end];
        rest = &rest[end + 1..];
        let (closes, inside) = inside.strip_prefix('/').map_or((false, inside), |i| (true, i));
        let cut = inside.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(inside.len());
        let name = inside[..cut].to_ascii_lowercase();
        if !closes && (name == "script" || name == "style") {
            rest = rest.find(&format!("</{name}")).map_or("", |end| &rest[end..]);
            continue;
        }
        r.tag(&name, closes, &inside[cut..]);
    }
    r.line.push(rest);
    r.flush(false);
    r
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn list<T>(items: &[T], each: impl Fn(&T) -> String) -> String {
    format!("[{}]", items.iter().map(each).collect::<Vec<_>>().join(","))
}

fn periods(e: &Entry) -> String {
    list(&e.periods, |p| {
        let actions = list(&p.actions, |a| format!("{{\"text\":{},\"highlight\":{}}}", quote(&a.text), list(&a.highlight, |h| quote(h))));
        format!("{{\"time\":{},\"actions\":{actions}}}", quote(&p.time))
    })
}

/// The guide file and how many entries it has; Err says why the page is none.
pub fn make(html: &str) -> Result<(String, usize), String> {
    let r = read(html);
    let entries: Vec<&Entry> = r.entries.iter().filter(|e| e.periods.iter().any(|p| !p.actions.is_empty())).collect();
    if entries.len() < game::GUIDE_FEWEST_DAYS {
        return Err(format!("the page has changed, so this version of the app cannot read it ({} days found)", entries.len()));
    }
    let author = if r.author.is_empty() { game::GUIDE_SITE.to_string() } else { format!("{} ({})", r.author, game::GUIDE_SITE) };
    let (mut by_date, mut schedule) = (Vec::new(), Vec::new());
    let (mut taken, mut keys) = (BTreeSet::new(), BTreeSet::new());
    // an entry of its own goes before one a day shares
    for shared in [false, true] {
        for e in entries.iter().filter(|e| e.to.is_some() == shared) {
            let days = e.to.as_ref().map_or_else(|| vec![e.from.clone()], |to| second::span(&e.from, to));
            let key = if days.len() > 1 { format!("{}_{}", e.from, days[days.len() - 1]) } else { e.from.clone() };
            if !keys.insert(key.clone()) {
                continue;
            }
            let days = if days.is_empty() { vec![e.from.clone()] } else { days };
            for day in days {
                if taken.insert(day.clone()) {
                    by_date.push(format!("{}:{}", quote(&day), quote(&key)));
                }
            }
            schedule.push(format!("{}:{{\"label\":{},\"periods\":{}}}", quote(&key), quote(&e.label), periods(e)));
        }
    }
    let json = format!(
        "{{\"title\":{},\"game\":{},\"author\":{},\"by_date\":{{{}}},\"schedule\":{{{}}}}}",
        quote(game::NAME),
        quote(game::NAME),
        quote(&author),
        by_date.join(","),
        schedule.join(",")
    );
    Ok((json, entries.len()))
}

/// For Java: `ok json days` or `error why`.
pub fn answer(html: &str) -> String {
    match make(html) {
        Ok((json, days)) => wire::record(&["ok", &json, &days.to_string()]),
        Err(why) => wire::record(&["error", &why]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::Guide;

    /// A made-up page in the walkthrough's shape: `middle` is its own days, enough plain ones follow.
    fn page(middle: &str) -> String {
        let plain: String = (0..game::GUIDE_FEWEST_DAYS)
            .map(|i| format!("<p><strong>{}/{} Someday</strong></p>\n<ul>\n<li><strong>Evening</strong>\n<ul>\n<li>rest {i}</li>\n</ul>\n</li>\n</ul>\n", 6 + i / 28, 1 + i % 28))
            .collect();
        format!(
            "<html><p>1/1 not the article</p><div class=\"entry-content\" itemprop=\"text\"><p>Welcome.</p>\
             <p><em>Text by <a href=\"x\">Some One</a>, checked by <a>Another</a>.</em></p>{middle}{plain}\
             <p>Be sure to look at the other pages.</p></div><footer>Filed</footer></article>\
             <article><p>5/3 a comment</p></article></html>"
        )
    }

    fn guide(middle: &str) -> Guide {
        let (json, _) = make(&page(middle)).unwrap();
        assert_eq!(Guide::problem(&json), None);
        Guide::parse(&json).unwrap()
    }

    #[test]
    fn a_day_has_its_times_and_actions() {
        let g = guide(
            "<p><strong>4/8 Wednesday</strong></p>\n<ul>\n<li><strong>Morning</strong>\n<ul>\n<li>Feed&nbsp;the <span style=\"color: #ff0000;\">red \
             cat</span> &amp; the dog&#8217;s\n friend</li>\n<li>Sleep</li>\n</ul>\n</li>\n<li><strong>Evening:</strong> read a \"book\"</li>\n</ul>",
        );
        assert_eq!(g.title(), "Persona 3 Reload by Some One (PowerPyx)");
        assert_eq!(g.first(), Some("04-08"));
        let d = g.day("04-08");
        assert_eq!(d.text, "MORNING\n\n◆  Feed the red cat & the dog’s friend\n◆  Sleep\n\nEVENING\n\n◆  read a \"book\"\n\n");
        let red = d.marks.iter().find(|m| m.style == crate::guide::day::Style::Red).unwrap();
        let shown: Vec<u16> = d.text.encode_utf16().collect();
        assert_eq!(String::from_utf16(&shown[red.from as usize..red.to as usize]).unwrap(), "red cat");
    }

    #[test]
    fn days_that_share_an_entry() {
        let g = guide(
            "<p><strong>4/29 Monday – 5/2 Friday</strong></p><ul><li><strong>Daytime</strong><ul><li>study</li></ul></li></ul>\
             <p><strong>4/30 Tuesday</strong></p><ul><li><strong>Daytime</strong><ul><li>swim</li></ul></li></ul>",
        );
        assert_eq!(g.day("05-01").text, "4/29 Monday – 5/2 Friday\n\nDAYTIME\n\n◆  study\n\n");
        assert_eq!(g.day("04-30").text, "DAYTIME\n\n◆  swim\n\n");
        assert_eq!(g.step("05-02", true), "06-01");
    }

    #[test]
    fn paragraphs_between_days_stay_with_the_day_before() {
        let g = guide(
            "<p>4/8 Wednesday</p><ul><li><strong>Morning</strong><ul><li>a</li></ul></li></ul><p>(One + two)</p><p><strong>Dark Hour</strong></p>\
             <ul><li>b</li></ul><p>LAST CHANCE</p><p>4/9 Thursday</p><ul><li>no time given</li></ul>",
        );
        assert_eq!(g.day("04-08").text, "MORNING\n\n◆  a\n◆  (One + two)\n\nDARK HOUR\n\n◆  b\n◆  LAST CHANCE\n\n");
        assert_eq!(g.day("04-09").text, "◆  no time given\n\n");
        let last = g.day_for("03-31").unwrap().to_string();
        assert!(!g.day(&last).text.contains("other pages"));
    }

    #[test]
    fn another_page_is_refused() {
        for html in ["", "<", "<p", "&", "<p>4/8 Wednesday</p>", "<!-- ", "<script>", "plain text", "<div class=\"entry-content"] {
            assert!(make(html).unwrap_err().contains("0 days found"), "{html}");
        }
    }

    /// Cut or damaged anywhere, a page gives a guide or a reason, never a crash.
    #[test]
    fn a_damaged_page_never_crashes() {
        let whole = page("<p>4/8 X é</p><ul><li><strong>M</strong><ul><li><span style=\"color:red\">é &#233; &bad; &#0;</span></li></ul></li></ul>");
        for at in (0..whole.len()).filter(|&i| whole.is_char_boundary(i)).step_by(7) {
            let _ = make(&whole[..at]);
            let _ = make(&format!("{}</ul></li></span></strong>{}", &whole[..at], &whole[at..]));
        }
    }
}
