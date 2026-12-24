//! What the bottom screen decides without drawing: which picture follows which, when the fight's cover
//! comes and goes, the day change's days and moons, and the guide page's labels.
//! The state goes in and comes back as text; Java holds it.

use crate::battle::value;
use crate::game;
use crate::guide::{Guide, order};
use crate::wire;

pub const STARTING: i32 = 0;
pub const MENU: i32 = 1;
pub const GAME: i32 = 2;

/// The date is looked at once a second; a fight's cover that gets no enemies goes after nine.
const DATE_EVERY_MS: i64 = 1000;
const COVER_MOST_MS: i64 = 9000;
/// A jump of up to this many days turns over each day in between.
const MOST_DAYS: i64 = 7;
const MOON_DAYS: f64 = 29.53;

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    first: String,
    live: String,
    moved: bool,
    /// The host's battle_core last seen: -1 not read yet, so a fight already on starts no cover.
    fight: i32,
    cover_at: i64,
    date_at: i64,
    mode: i32,
}

impl State {
    pub fn new() -> State {
        State {
            first: String::new(),
            live: String::new(),
            moved: false,
            fight: -1,
            cover_at: 0,
            date_at: i64::MIN / 2,
            mode: -1,
        }
    }

    pub fn encode(&self) -> String {
        let n = [i64::from(self.moved), i64::from(self.fight), self.cover_at, self.date_at, i64::from(self.mode)].map(|v| v.to_string());
        wire::record(&[&self.first, &self.live, &n[0], &n[1], &n[2], &n[3], &n[4]])
    }

    pub fn decode(text: &str) -> State {
        let f = wire::fields(text);
        if f.len() != 7 {
            return State::new();
        }
        let num = |i: usize| f[i].parse::<i64>().unwrap_or(0);
        State {
            first: f[0].clone(),
            live: f[1].clone(),
            moved: num(2) != 0,
            fight: num(3) as i32,
            cover_at: num(4),
            date_at: num(5),
            mode: num(6) as i32,
        }
    }
}

impl Default for State {
    fn default() -> State {
        State::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cover {
    Keep = 0,
    Start = 1,
    Fade = 2,
}

/// What the screen is told to do at one look.
#[derive(Debug, PartialEq)]
pub struct Step {
    pub mode: i32,
    pub cover: Cover,
    /// The battle page is up.
    pub enemies: bool,
    /// The day change to play.
    pub day: Option<(String, String)>,
}

/// What Java knows: the time, whether the game has drawn, whether it is still starting, the cover and the
/// battle page as they are.
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    pub now: i64,
    pub framed: bool,
    pub starting: bool,
    pub cover_running: bool,
    pub enemies_up: bool,
}

pub fn step(s: &mut State, snapshot: &str, seen: Seen) -> Step {
    let mut day = None;
    if seen.now - s.date_at >= DATE_EVERY_MS {
        s.date_at = seen.now;
        if let Some(d) = value(snapshot, "guide_date").filter(|d| order(d) >= 0) {
            if s.first.is_empty() {
                s.first = d.to_string();
            }
            if !s.live.is_empty() && s.live != d {
                s.moved = true;
                if s.mode == GAME || s.mode == MENU {
                    day = Some((s.live.clone(), d.to_string()));
                }
            } else if d != s.first {
                s.moved = true;
            }
            s.live = d.to_string();
        }
    }
    // the game keeps its default date on the title screen: until the date moves, that is the menu
    let mode = if seen.starting || !seen.framed {
        STARTING
    } else if s.live.is_empty() || !s.moved && s.live == game::DEFAULT_DATE {
        MENU
    } else {
        GAME
    };
    let core = value(snapshot, "battle_core");
    let on = core == Some("1");
    let mut cover = Cover::Keep;
    let mut running = seen.cover_running;
    if core.is_some() {
        if on && s.fight == 0 && mode == GAME && !seen.enemies_up && !running {
            cover = Cover::Start;
            running = true;
            s.cover_at = seen.now;
        }
        s.fight = i32::from(on);
    }
    if running && !seen.enemies_up && (mode != GAME || !on || seen.now - s.cover_at > COVER_MOST_MS) {
        cover = Cover::Fade;
    }
    let fighting = value(snapshot, "battle_ids").is_some_and(|v| !v.is_empty());
    s.mode = mode;
    Step {
        mode,
        cover,
        enemies: mode == GAME && fighting,
        day,
    }
}

/// `step` as text: the new state's record, then `mode TAB cover TAB enemies TAB day from TAB day to`.
pub fn step_text(state: &str, snapshot: &str, seen: Seen) -> String {
    let mut s = State::decode(state);
    let st = step(&mut s, snapshot, seen);
    let (from, to) = st.day.unwrap_or_default();
    let n = [st.mode, st.cover as i32, i32::from(st.enemies)].map(|v| v.to_string());
    format!("{}\n{}", s.encode(), wire::record(&[&n[0], &n[1], &n[2], &from, &to]))
}

// ---- dates ----

/// Days since 1970-01-01 of a date of the proleptic Gregorian calendar.
fn civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(if m <= 2 { y - 1 } else { y });
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn month_day(days: i64) -> (u32, u32) {
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (m as u32, d as u32)
}

/// The day of a "MM-DD" of the game's year, as days since 1970.
fn date(mmdd: &str) -> Option<i64> {
    let (m, d): (u32, u32) = (mmdd.get(0..2)?.parse().ok()?, mmdd.get(3..5)?.parse().ok()?);
    let y = if m >= 4 { game::CALENDAR_YEAR } else { game::CALENDAR_YEAR + 1 };
    let days = civil(y, m, d);
    ((1..=12).contains(&m) && month_day(days) == (m, d)).then_some(days)
}

/// Every day from one "MM-DD" to another as "MM-DD", at most a month; empty when they are no such days.
pub fn span(from: &str, to: &str) -> Vec<String> {
    let (Some(a), Some(b)) = (date(from), date(to)) else { return Vec::new() };
    if !(a..=a + 31).contains(&b) {
        return Vec::new();
    }
    (a..=b).map(month_day).map(|(m, d)| format!("{m:02}-{d:02}")).collect()
}

fn weekday(days: i64) -> &'static str {
    // 1970-01-01 was a Thursday
    ["THURSDAY", "FRIDAY", "SATURDAY", "SUNDAY", "MONDAY", "TUESDAY", "WEDNESDAY"][days.rem_euclid(7) as usize]
}

/// The moon on a day: 0 full, 0.5 new.
fn phase(days: i64) -> f64 {
    let (y, m, d) = game::FULL_MOON;
    let since = (days - civil(y, m, d)) as f64 / MOON_DAYS;
    since - since.floor()
}

/// The days a change turns over, one a line: `M/D TAB weekday's three letters TAB moon phase`.
/// Empty when either date is none.
pub fn days(from: &str, to: &str) -> String {
    let (Some(a), Some(b)) = (date(from), date(to)) else { return String::new() };
    let list: Vec<i64> = if (1..=MOST_DAYS).contains(&(b - a)) { (a..=b).collect() } else { vec![b] };
    let line = |&d: &i64| {
        let (m, day) = month_day(d);
        wire::record(&[&format!("{m}/{day}"), &weekday(d)[..3], &format!("{:.5}", phase(d))])
    };
    list.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// "M/D" of a "MM-DD"; empty for anything else.
fn label(mmdd: &str) -> String {
    match (mmdd.get(0..2).and_then(|m| m.parse::<u32>().ok()), mmdd.get(3..5).and_then(|d| d.parse::<u32>().ok())) {
        (Some(m), Some(d)) => format!("{m}/{d}"),
        _ => String::new(),
    }
}

/// The guide page's banner: `M/D TAB weekday`.
pub fn banner(mmdd: &str) -> String {
    wire::record(&[&label(mmdd), date(mmdd).map_or("", weekday)])
}

/// The line under the banner. `shown` is the day on the page, `today` the game's date ("" before the first).
pub fn note(shown: &str, today: &str, following: bool, title: &str) -> String {
    let title = title.to_uppercase();
    if shown.is_empty() {
        return title;
    }
    let lead = if today.is_empty() {
        if following {
            return format!("WAITING FOR THE IN-GAME DATE  |  {title}");
        }
        String::new()
    } else if !following {
        format!("BROWSING  |  GAME {}  |  ", label(today))
    } else if today == shown {
        "TODAY  |  ".to_string()
    } else {
        format!("GAME {}  |  NOTHING NEW SINCE {}  |  ", label(today), label(shown))
    };
    lead + &title
}

/// One day of the guide file for the page: `day TAB shown TAB earlier TAB later TAB guide's title`, then
/// `text TAB the day's text`, then `mark TAB from TAB to TAB style` (UTF-16 offsets, `day::Style`'s number).
/// `yyyymmdd` 0 asks for the first day; a date between two days shows the earlier. None: no such guide.
pub fn guide_day(json: &str, yyyymmdd: i32) -> Option<String> {
    let guide = Guide::parse(json).ok()?;
    let asked = format!("{:02}-{:02}", (yyyymmdd / 100) % 100, yyyymmdd % 100);
    let shown = (yyyymmdd > 0).then(|| guide.day_for(&asked)).flatten().or_else(|| guide.first())?;
    let day = guide.day(shown);
    let mut out = wire::record(&["day", shown, guide.step(shown, false), guide.step(shown, true), guide.title()]);
    out.push('\n');
    out.push_str(&wire::record(&["text", &day.text]));
    for m in &day.marks {
        out.push('\n');
        out.push_str(&wire::record(&["mark", &m.from.to_string(), &m.to.to_string(), &(m.style as u8).to_string()]));
    }
    Some(out)
}

/// The words of the card before the game: its small heading and its waiting line, each may be empty.
pub fn card_words(mode: i32, hour: i32) -> String {
    let head = match () {
        _ if mode == STARTING => "STARTING THE GAME",
        _ if hour == 0 => "THE DARK HOUR",
        _ => "",
    };
    wire::record(&[head, if mode == STARTING { "Getting the game ready" } else { "" }, game::CARD_NAME[0], game::CARD_NAME[1]])
}

pub fn name_language(phone: &str) -> &'static str {
    game::NAME_LANGUAGES.iter().find(|&&l| l == phone).copied().unwrap_or(game::NAME_LANGUAGES[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(now: i64) -> Seen {
        Seen {
            now,
            framed: true,
            starting: false,
            cover_running: false,
            enemies_up: false,
        }
    }

    fn snap(date: &str, core: &str, ids: &str) -> String {
        format!("guide_date={date}\nbattle_core={core}\nbattle_ids={ids}\n")
    }

    #[test]
    fn the_menu_stays_until_the_date_moves() {
        let mut s = State::new();
        assert_eq!(step(&mut s, "", Seen { framed: false, ..seen(0) }).mode, STARTING);
        assert_eq!(step(&mut s, "", Seen { starting: true, ..seen(50) }).mode, STARTING);
        assert_eq!(step(&mut s, &snap("04-06", "0", ""), seen(1100)).mode, MENU);
        let next = step(&mut s, &snap("06-09", "0", ""), seen(2200));
        assert_eq!((next.mode, next.day), (GAME, Some(("04-06".into(), "06-09".into()))));
        assert_eq!(step(&mut s, &snap("04-06", "0", ""), seen(3300)).mode, GAME);
    }

    #[test]
    fn a_save_of_another_date_is_the_game_at_once() {
        let mut s = State::new();
        let st = step(&mut s, &snap("05-01", "0", ""), seen(0));
        assert_eq!((st.mode, st.day), (GAME, None));
    }

    #[test]
    fn the_date_is_looked_at_once_a_second() {
        let mut s = State::new();
        step(&mut s, &snap("05-01", "0", ""), seen(0));
        assert_eq!(step(&mut s, &snap("05-02", "0", ""), seen(950)).day, None);
        assert!(step(&mut s, &snap("05-02", "0", ""), seen(1000)).day.is_some());
    }

    #[test]
    fn the_cover_starts_when_a_fight_turns_on() {
        let mut s = State::new();
        assert_eq!(step(&mut s, &snap("05-01", "1", ""), seen(0)).cover, Cover::Keep);
        step(&mut s, &snap("05-01", "0", ""), seen(50));
        assert_eq!(step(&mut s, &snap("05-01", "1", ""), seen(100)).cover, Cover::Start);
        let running = |now| Seen { cover_running: true, ..seen(now) };
        assert_eq!(step(&mut s, &snap("05-01", "1", ""), running(9100)).cover, Cover::Keep);
        assert_eq!(step(&mut s, &snap("05-01", "1", ""), running(9101)).cover, Cover::Fade);
        assert_eq!(step(&mut s, &snap("05-01", "0", ""), running(200)).cover, Cover::Fade);
        let up = step(
            &mut s,
            &snap("05-01", "1", "5"),
            Seen {
                enemies_up: true,
                ..running(20000)
            },
        );
        assert_eq!((up.cover, up.enemies), (Cover::Keep, true));
    }

    #[test]
    fn state_goes_round() {
        let mut s = State::new();
        step(&mut s, &snap("05-01", "1", ""), seen(5));
        assert_eq!(State::decode(&s.encode()), s);
        assert_eq!(State::decode(""), State::new());
        assert!(step_text("", "", seen(0)).ends_with("\n1\t0\t0\t\t"));
    }

    #[test]
    fn a_short_jump_turns_over_each_day() {
        let d = days("04-07", "04-09");
        let lines: Vec<&str> = d.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].split('\t').take(2).collect::<Vec<_>>(), ["4/7", "TUE"]);
        assert_eq!(lines[2], "4/9\tTHU\t0.00000");
        assert_eq!(days("04-07", "04-14").lines().count(), 8);
        assert_eq!(days("04-07", "04-15").lines().count(), 1);
        assert_eq!(days("05-07", "04-15").lines().count(), 1);
        assert_eq!(days("12-31", "01-02").lines().count(), 3);
        assert_eq!(days("x", "04-15"), "");
    }

    #[test]
    fn banner_and_note() {
        assert_eq!(banner("01-01"), "1/1\tFRIDAY");
        assert_eq!(note("04-10", "", true, "Guide"), "WAITING FOR THE IN-GAME DATE  |  GUIDE");
        assert_eq!(note("04-10", "04-10", true, "g"), "TODAY  |  G");
        assert_eq!(note("04-10", "04-12", true, "g"), "GAME 4/12  |  NOTHING NEW SINCE 4/10  |  G");
        assert_eq!(note("04-09", "04-12", false, "g"), "BROWSING  |  GAME 4/12  |  G");
    }

    #[test]
    fn a_guide_day_with_its_neighbours() {
        let g = r#"{"title":"T","by_date":{"main":{"04-07":["a"],"04-09":["a"]}},"entries":{"a":{"topic":"","blocks":[{"type":"note","text":"N"}]}}}"#;
        let d = guide_day(g, 20090408).unwrap();
        assert!(d.starts_with("day\t04-07\t04-07\t04-09\tT\ntext\tN\\n\\n\nmark\t0\t1\t"));
        assert!(guide_day(g, 0).unwrap().starts_with("day\t04-07"));
        assert!(guide_day(g, 20090401).unwrap().starts_with("day\t04-07"));
        assert_eq!(guide_day("nonsense", 0), None);
    }

    #[test]
    fn card_words_and_languages() {
        assert_eq!(card_words(MENU, 12), "\t\tPERSONA 3\tRELOAD");
        assert!(card_words(MENU, 0).starts_with("THE DARK HOUR\t"));
        assert!(card_words(STARTING, 0).starts_with("STARTING THE GAME\tGetting the game ready\t"));
        assert_eq!(name_language("de"), "de");
        assert_eq!(name_language("ja"), "en");
    }
}
