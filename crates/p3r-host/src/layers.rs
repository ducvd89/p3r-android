//! The game's 2D on a picture that is not 16:9. `OrderingTablePlugin` lays everything out on 1920 x 1080, fits that area into the
//! picture and centres it, with three gaps that a 16:9 picture never shows:
//!
//! - a picture drawn with an Unreal material (movies, logos, menu backgrounds) is scaled but not centred;
//! - a background or a fade ends at the area's edge, so the rest of the screen keeps what was there. Movies stay in the area;
//! - menus keep panels waiting outside the area until they slide in: they are hidden there.
//!
//! The System page draws its entries into its background first: they are made smaller there, so that they end where they belong.
//!
//! The field's HUD (date, minimap, button hints) and the battle's (enemy's name, party, what a friend says) and conversations move
//! from the area's edges to the screen's. Menus use the same hints, below a
//! line of their own: there they stay.
//!
//! While main is loaded, a branch in each of eight functions goes to a bridge in the unused room behind main's code, and the
//! bridge calls the functions here.

use crate::output::{self, Word};
use std::cell::RefCell;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const AREA: [f32; 2] = [1920.0, 1080.0];
/// Movies are drawn with their coded height; pictures and backgrounds with the area's.
const MOVIE_HEIGHT: f32 = 1088.0;

/// The plugin's drawing context from its target's size on.
const CTX_TARGET: usize = 0x1c;
/// FCanvasTileItem.
const TILE_POSITION: usize = 0x08;
const TILE_SIZE: usize = 0x38;
/// The texture's place at the picture's bottom right.
const TILE_END: usize = 0x4c;

/// The context of the rectangle drawn next; the bridge stores it.
static CONTEXT: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());

/// The element drawn next, from `ELEMENT_FROM` on; the bridge stores it.
static ELEMENT: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
const ELEMENT_FROM: usize = 0x08;
/// Unused room in an element (after a delegate's 32-bit size), where `made` leaves its number in `HUD` + 1, or 0.
const ELEMENT_MARK: usize = 0x14;

/// The panel that draws now (UBtlGuiDrawComponent); the bridge stores it.
static PANEL: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
/// Where a panel calls what it is made of.
const PANEL_DRAWS: std::ops::Range<u64> = 0xa0_7300..0xa0_7414;

/// The window that shows a friend's words in battle (UMsgProcWindow_Assist); the bridge stores it.
static ASSIST: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
/// Its middle across, an f32 in the area's units: near the left or the right end.
const ASSIST_X: usize = 0x10c;

/// The part of the screen's width that a camera covers at one end, in the target's pixels.
static CUTOUT: AtomicU32 = AtomicU32::new(0);

/// Main's address in memory.
static BASE: AtomicU64 = AtomicU64::new(0);

/// The edges a part belongs to (-1 left / top, 1 right / bottom), and whether a camera in the screen may cover it.
#[derive(Clone, Copy)]
struct To {
    edge: [f32; 2],
    under: bool,
}

/// Which of the objects that a function draws.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Which {
    Any,
    /// A battle panel made in the editor: of this class.
    Of(&'static str),
    /// `ASSIST` on the right (true) or left half.
    Right(bool),
}

/// Parts of the HUD: the function in main that draws it, its Tick or one that its Tick calls.
struct Part {
    tick: std::ops::Range<u64>,
    which: Which,
    to: To,
}
const TALK: To = To { edge: [-1.0, 1.0], under: true };
const HUD: [Part; 12] = [
    // the minimap with the place's name
    Part { tick: 0x112_bfb0..0x112_c180, which: Which::Any, to: To { edge: [-1.0, 1.0], under: false } },
    // the date
    Part { tick: 0x114_55c0..0x114_5a3c, which: Which::Any, to: To { edge: [1.0, -1.0], under: false } },
    // the button hints
    Part { tick: 0x114_8060..0x114_8240, which: Which::Any, to: To { edge: [-1.0, 1.0], under: false } },
    // a conversation: the speaker's portrait is cut off straight where the area ends, so it goes all the way, and the text box with
    // it, which points at the speaker. UMsgManager draws many kinds of windows (UMsgProcWindow_*): of those the plain one, the
    // thoughts and both lists of answers; the portrait has its own Tick (UBustupDraw). Questions and explanations in the middle of the
    // screen stay there
    Part { tick: 0x11d_52f0..0x11d_5d58, which: Which::Any, to: TALK },
    Part { tick: 0x11b_c2e0..0x11b_cdc0, which: Which::Any, to: TALK },
    Part { tick: 0x11c_0540..0x11c_1818, which: Which::Any, to: TALK },
    Part { tick: 0x11d_2a20..0x11d_3f40, which: Which::Any, to: TALK },
    Part { tick: 0xf2_b234..0xf2_b304, which: Which::Any, to: TALK },
    // what a friend says in battle, with a portrait: at the top, on either side
    Part { tick: 0x11b_9c60..0x11b_abac, which: Which::Right(false), to: To { edge: [-1.0, -1.0], under: true } },
    Part { tick: 0x11b_9c60..0x11b_abac, which: Which::Right(true), to: To { edge: [1.0, -1.0], under: true } },
    // a battle's party list, right below those words
    Part { tick: 0x120_77a0..0x120_7818, which: Which::Any, to: To { edge: [1.0, -1.0], under: false } },
    // the name of the enemy aimed at
    Part { tick: PANEL_DRAWS, which: Which::Of("BP_BtlTargetInfo_C"), to: To { edge: [-1.0, -1.0], under: false } },
];

/// UMoviePanel's Tick, which draws every movie: a black rectangle, and the picture in the area's width and `MOVIE_HEIGHT`.
const MOVIE_TICK: std::ops::Range<u64> = 0xe7_3df8..0xe7_3f50;
/// Its mark in an element.
const MOVIE_MARK: u32 = u32::MAX;

/// How a movie was drawn last, for the log.
static SHOWN: Mutex<Option<([f32; 4], Fit)>> = Mutex::new(None);

/// When a menu's full-screen background was drawn last, in milliseconds. Menus draw it every frame, the field has none, and there
/// something outside the area is meant to be seen (the marks over people's heads).
static MENU: AtomicU64 = AtomicU64::new(0);
const MENU_MS: u64 = 60;
/// How much larger than the area that background was drawn: an f32's bits.
static GROWN: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// The changed vertices of the draw in progress; the game's own stay as they are, it draws them again.
    static CHANGED: RefCell<Vec<Vertex>> = const { RefCell::new(Vec::new()) };
}

/// Milliseconds since the first call, from `MENU_MS` on.
fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + MENU_MS + 1
}

/// x, y, z, w, colour, texture x, y, two more.
type Vertex = [f32; 12];

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
struct Fit {
    /// In pixels.
    target: [i32; 2],
    /// The whole target in the area's units.
    layout: [f32; 2],
    /// From the area at the target's top left to the centred one, in half targets.
    offset: [f32; 2],
}

impl Fit {
    /// Beside / above the centred area, in its units; 0 when nothing is centred.
    fn pad(&self, i: usize) -> f32 {
        if self.offset[i] > 0.0 { ((self.layout[i] - AREA[i]) / 2.0).max(0.0) } else { 0.0 }
    }

    /// How far a part moves towards its edges, in the area's units: up to the screen's, or to a camera there.
    fn shift(&self, to: To, cutout: f32) -> [f32; 2] {
        let covered = [if to.under { 0.0 } else { cutout * self.layout[0] / self.target[0] as f32 }, 0.0];
        [0, 1].map(|i| to.edge[i] * (self.pad(i) - covered[i]).max(0.0))
    }

    /// The factor for a whole background. The game cuts its size down to whole pixels: a little more than needed, so that no line
    /// stays open at the edge.
    fn grown(&self) -> f32 {
        self.cover() * 1.003
    }

    /// From the area to the whole target, about the middle.
    fn cover(&self) -> f32 {
        (0..2).map(|i| (AREA[i] + 2.0 * self.pad(i)) / AREA[i]).fold(1.0, f32::max)
    }
}

/// The game's shapes have a second outline this much outside the first at most, for a smooth border.
const SOFT: f32 = 3.0;

fn ends(v: &[Vertex]) -> [(f32, f32); 2] {
    [0, 1].map(|i| v.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[i]), b.max(p[i]))))
}

/// Whether something from `e.0` to `e.1` is completely beside / above / below the centred area.
fn outside(e: [(f32, f32); 2], fit: &Fit) -> bool {
    (0..2).any(|i| fit.pad(i) > 0.0 && (e[i].1 <= SOFT || e[i].0 >= AREA[i] - SOFT))
}

/// A rectangle over the whole area grows about the middle until it covers the target. One over the whole length of an edge
/// reaches the target's edge there. Anything else is left alone. Returns whether it changed something.
fn widen(v: &mut [Vertex], fit: &Fit) -> bool {
    let e = ends(v);
    let near = |a: f32, b: f32| (a - b).abs() <= SOFT;
    let (low, high) = (|i: usize| e[i].0 <= 0.5, |i: usize| e[i].1 >= AREA[i] - 0.5);
    let across = |i: usize| fit.pad(i) > 0.0 && low(1 - i) && high(1 - i) && (low(i) || high(i)) && e[i].1 - e[i].0 > 2.0 * SOFT;
    let Some(i) = (0..2).find(|&i| across(i)) else { return false };
    if !v.iter().all(|p| (0..2).all(|i| near(p[i], e[i].0) || near(p[i], e[i].1))) {
        return false;
    }
    let (pad, f) = (fit.pad(i), fit.cover());
    for p in v.iter_mut() {
        if low(i) && high(i) {
            p[0] = AREA[0] / 2.0 + (p[0] - AREA[0] / 2.0) * f;
            p[1] = AREA[1] / 2.0 + (p[1] - AREA[1] / 2.0) * f;
        } else if low(i) && near(p[i], e[i].0) {
            p[i] -= pad;
        } else if high(i) && near(p[i], e[i].1) {
            p[i] += pad;
        }
    }
    true
}

/// What to draw instead of `v`, if anything. `to` is a HUD part's.
fn change(v: &mut [Vertex], fit: &Fit, menu: bool, to: Option<To>) -> bool {
    if menu && outside(ends(v), fit) {
        // no area: nothing is drawn
        v.iter_mut().for_each(|p| (p[0], p[1]) = (0.0, 0.0));
        return true;
    }
    let Some(to) = to else { return widen(v, fit) };
    // the minimap is put together elsewhere and comes as pictures of the whole area: they move like the rest
    let shift = fit.shift(to, CUTOUT.load(Relaxed) as f32);
    v.iter_mut().for_each(|p| (0..2).for_each(|i| p[i] += shift[i]));
    true
}

/// The part of the HUD whose Tick is among these return addresses in main. `is` tells whether the object drawing now is this
/// one (it is not asked about `Any`).
fn part(mut returns: impl Iterator<Item = u64>, is: impl Fn(Which) -> bool) -> Option<usize> {
    returns.find_map(|a| HUD.iter().position(|p| p.tick.contains(&a) && (p.which == Which::Any || is(p.which))))
}

/// The game's table of names in main (FNamePool): pointers to blocks of entries, each a 16-bit head and the text.
const NAMES: u64 = 0x7e4_4180 + 0x28;

/// The text of a name; None for one in UTF-16.
unsafe fn name<'a>(blocks: *const *const u8, id: u32) -> Option<&'a [u8]> {
    let block = *blocks.add(id as usize >> 16);
    if block.is_null() {
        return None;
    }
    let entry = block.add((id as usize & 0xffff) * 2);
    let head = entry.cast::<u16>().read();
    (head & 1 == 0).then(|| std::slice::from_raw_parts(entry.add(2), head as usize >> 6))
}

/// The names of the classes of a UObject, of the one it belongs to, and of that one's.
unsafe fn classes<'a>(blocks: *const *const u8, mut object: *const u8) -> [Option<&'a [u8]>; 3] {
    const CLASS: usize = 0x10;
    const NAME: usize = 0x18;
    const OUTER: usize = 0x20;
    [(); 3].map(|()| {
        let class = object.as_ref().map(|o| *(o as *const u8).add(CLASS).cast::<*const u8>()).filter(|c| !c.is_null())?;
        object = *object.add(OUTER).cast::<*const u8>();
        name(blocks, *class.add(NAME).cast::<u32>())
    })
}

/// Whether the object drawing now is this one.
unsafe fn is(which: Which) -> bool {
    match which {
        Which::Any => true,
        Which::Of(class) => {
            let blocks = BASE.load(Relaxed).wrapping_add(NAMES) as *const *const u8;
            classes(blocks, PANEL.load(Relaxed)).contains(&Some(class.as_bytes()))
        }
        Which::Right(right) => {
            let window = ASSIST.load(Relaxed);
            !window.is_null() && (window.add(ASSIST_X).cast::<f32>().read_unaligned() > AREA[0] / 2.0) == right
        }
    }
}

/// What `made` leaves in an element that a function with these return addresses makes.
fn mark(mut returns: impl Iterator<Item = u64>, is: impl Fn(Which) -> bool) -> u32 {
    // its Tick calls the function that makes the picture, and the rectangle's one more
    let first: Vec<u64> = (0..2).map_while(|_| returns.next()).collect();
    if first.iter().any(|a| MOVIE_TICK.contains(a)) {
        return MOVIE_MARK;
    }
    part(first.into_iter().chain(returns), is).map_or(0, |i| i as u32 + 1)
}

/// The game makes `element`; `frame` is the frame record of the drawing function, which leads to its callers'.
unsafe extern "C" fn made(element: *mut u8, mut frame: *const u64) {
    let base = BASE.load(Relaxed);
    let returns = std::iter::from_fn(|| {
        let [next, back] = frame.cast::<[u64; 2]>().as_ref()?;
        // a frame lies above the one it called; the address is signed in its high bits
        frame = if *next > frame as u64 && *next & 7 == 0 { *next as *const u64 } else { std::ptr::null() };
        Some((back & 0x7f_ffff_ffff).wrapping_sub(base))
    });
    let mark = mark(returns.take(16), |w| is(w));
    element.add(ELEMENT_MARK).cast::<u32>().write_unaligned(mark);
}

/// The edges of the HUD part that the element drawn next belongs to, in the field.
unsafe fn part_of(menu: bool) -> Option<To> {
    if menu {
        return None;
    }
    HUD.get((marked() as usize).wrapping_sub(1)).map(|p| p.to)
}

/// The mark of the element drawn next.
unsafe fn marked() -> u32 {
    let element = ELEMENT.load(Relaxed);
    if element.is_null() { 0 } else { element.sub(ELEMENT_FROM).add(ELEMENT_MARK).cast::<u32>().read_unaligned() }
}

/// Where a movie's picture goes: 16:9 in the middle of the target, as large as fits. The lines that a coded picture has below the
/// 1080 of the movie are left out: on the console they are below the screen. Returns the texture's end down as well.
fn movie(target: [i32; 2]) -> ([f32; 2], [f32; 2], f32) {
    let target = target.map(|t| t as f32);
    let k = (target[0] / AREA[0]).min(target[1] / AREA[1]);
    let size = AREA.map(|a| (a * k).round());
    ([0, 1].map(|i| ((target[i] - size[i]) / 2.0).round()), size, AREA[1] / MOVIE_HEIGHT)
}

/// The black rectangle behind a movie covers every screen.
fn behind(v: &mut [Vertex]) {
    v.iter_mut().for_each(|p| (0..2).for_each(|i| p[i] = AREA[i] / 2.0 + (p[i] - AREA[i] / 2.0) * 4.0));
}

/// Where a material's picture goes, in pixels, and whether it is a menu's background.
fn place(position: [f32; 2], size: [f32; 2], fit: &Fit, menu: bool, to: Option<To>) -> ([f32; 2], [f32; 2], bool) {
    let target = fit.target.map(|t| t as f32);
    let at = [0, 1].map(|i| position[i] + (fit.offset[i] * target[i] / 2.0).round());
    let area = [0, 1].map(|i| target[i] / fit.layout[i] * AREA[i]);
    let whole = (0..2).all(|i| position[i] <= 1.0 && position[i] + size[i] >= area[i] - 2.0);
    let movie = size[1] * AREA[1] / area[1] > (AREA[1] + MOVIE_HEIGHT) / 2.0 && size[1] < area[1] * 1.02;
    if !whole || movie || fit.cover() == 1.0 {
        let units = [0, 1].map(|i| [position[i], position[i] + size[i]].map(|v| v * AREA[i] / area[i])).map(|[a, b]| (a, b));
        let shift = to.map_or([0.0; 2], |to| fit.shift(to, CUTOUT.load(Relaxed) as f32));
        let at = [0, 1].map(|i| at[i] + (shift[i] * target[i] / fit.layout[i]).round());
        return (at, if menu && outside(units, fit) { [0.0; 2] } else { size }, false);
    }
    let f = fit.grown();
    ([0, 1].map(|i| target[i] / 2.0 + (at[i] - target[i] / 2.0) * f), size.map(|s| s * f), true)
}

/// A picture that goes into a menu's background, which is drawn `f` times larger afterwards: where to draw it so that it ends at
/// the place and in the size the game means. The mark of the chosen entry is drawn on the screen itself and has to fit.
fn shrink(position: [f32; 2], size: [f32; 2], f: f32) -> ([f32; 2], [f32; 2]) {
    if position.iter().all(|&p| p <= 1.0) && (0..2).all(|i| position[i] + size[i] >= AREA[i] - 2.0) {
        return (position, size);
    }
    ([0, 1].map(|i| AREA[i] / 2.0 + (position[i] - AREA[i] / 2.0) / f), size.map(|s| s / f))
}

/// `v` is the game's vertex list of `n`, which it copies to the GPU next: returns the one to copy.
unsafe extern "C" fn vertices(v: *const Vertex, n: u32) -> *const Vertex {
    let ctx = CONTEXT.load(Relaxed);
    if ctx.is_null() || v.is_null() || n < 3 {
        return v;
    }
    let fit = ctx.add(CTX_TARGET).cast::<Fit>().read_unaligned();
    let movie = marked() == MOVIE_MARK;
    if fit.cover() == 1.0 && !movie {
        return v;
    }
    let menu = now().saturating_sub(MENU.load(Relaxed)) < MENU_MS;
    CHANGED.with_borrow_mut(|c| {
        c.clear();
        c.extend_from_slice(std::slice::from_raw_parts(v, n as usize));
        if movie {
            behind(c);
            return c.as_ptr();
        }
        if change(c, &fit, menu, part_of(menu)) { c.as_ptr() } else { v }
    })
}

/// `tile` is about to be drawn.
unsafe extern "C" fn picture(tile: *mut u8, ctx: *const u8) {
    let fit = ctx.add(CTX_TARGET).cast::<Fit>().read_unaligned();
    let (position, size) = (tile.add(TILE_POSITION).cast::<[f32; 2]>(), tile.add(TILE_SIZE).cast::<[f32; 2]>());
    if marked() == MOVIE_MARK {
        let (at, new, end) = movie(fit.target);
        let was = (position.read_unaligned(), size.read_unaligned());
        let seen = Some(([was.0[0], was.0[1], was.1[0], was.1[1]], fit));
        if let Ok(mut shown) = SHOWN.lock() && *shown != seen {
            log!("[movie] shown at {at:?} in {new:?}; the game meant {was:?} with {fit:?}");
            *shown = seen;
        }
        position.write_unaligned(at);
        size.write_unaligned(new);
        tile.add(TILE_END + 4).cast::<f32>().write_unaligned(end);
        return;
    }
    let time = now();
    let menu = time.saturating_sub(MENU.load(Relaxed)) < MENU_MS;
    let (at, new) = if fit.target.map(|t| t as f32) == AREA {
        if !menu {
            return;
        }
        shrink(position.read_unaligned(), size.read_unaligned(), f32::from_bits(GROWN.load(Relaxed)))
    } else {
        let (at, new, background) = place(position.read_unaligned(), size.read_unaligned(), &fit, menu, part_of(menu));
        if background {
            GROWN.store(fit.grown().to_bits(), Relaxed);
            MENU.store(time, Relaxed);
        }
        (at, new)
    };
    position.write_unaligned(at);
    size.write_unaligned(new);
}

/// A branch at `at` to a bridge, which ends with a branch to `at` + 4. `Back` and `Value` are filled in by `bridges`.
enum Step {
    Do(u32),
    Back,
    Value,
}
use Step::{Back, Do, Value};

/// Every rectangle selects its shaders here, with the context in x0.
const REMEMBER: (usize, u32, &[Step]) = (0x4b_179c, 0x5100_0468, &[
    Do(0x5800_0090), // ldr x16, Value
    Do(0xf900_0200), // str x0, [x16]
    Do(0x5100_0468), // sub w8, w3, #1: the replaced one
    Back,
    Value,
]);

/// A list of vertices is drawn: they are in x3, their number in w4.
const VERTICES: &[Step] = &[
    Do(0xd503_237f), // pacibsp: the replaced one
    Do(0xa9bb_7bfd), // stp x29, x30, [sp, #-0x50]!
    Do(0xa901_07e0), // stp x0, x1, [sp, #0x10]
    Do(0xa902_0fe2), // stp x2, x3, [sp, #0x20]
    Do(0xa903_17e4), // stp x4, x5, [sp, #0x30]
    Do(0xf900_23e6), // str x6, [sp, #0x40]
    Do(0xaa03_03e0), // mov x0, x3
    Do(0x2a04_03e1), // mov w1, w4
    Do(0x5800_0150), // ldr x16, Value
    Do(0xd63f_0200), // blr x16
    Do(0xf900_17e0), // str x0, [sp, #0x28]: the new x3
    Do(0xf940_23e6), // ldr x6, [sp, #0x40]
    Do(0xa943_17e4), // ldp x4, x5, [sp, #0x30]
    Do(0xa942_0fe2), // ldp x2, x3, [sp, #0x20]
    Do(0xa941_07e0), // ldp x0, x1, [sp, #0x10]
    Do(0xa8c5_7bfd), // ldp x29, x30, [sp], #0x50
    Back,
    Do(0xd503_201f), // nop
    Value,
];
const RECTANGLE: (usize, u32, &[Step]) = (0x4b_2920, 0xd503_237f, VERTICES);
const SHAPE: (usize, u32, &[Step]) = (0x4b_2120, 0xd503_237f, VERTICES);

/// A material's picture right before the canvas draws it: canvas x0, tile x1, context x19.
const PICTURE: (usize, u32, &[Step]) = (0x4b_39d0, 0xfc09_43e0, &[
    Do(0xfc09_43e0), // stur d0, [sp, #0x94]: the replaced one
    Do(0xa9bf_07e0), // stp x0, x1, [sp, #-0x10]!
    Do(0xaa01_03e0), // mov x0, x1
    Do(0xaa13_03e1), // mov x1, x19
    Do(0x5800_0090), // ldr x16, Value
    Do(0xd63f_0200), // blr x16
    Do(0xa8c1_07e0), // ldp x0, x1, [sp], #0x10
    Back,
    Value,
]);

/// Every element is set up for drawing here: it is in x3, `ELEMENT_FROM` further.
const SETUP: (usize, u32, &[Step]) = (0x4b_41e8, 0xf900_d802, &[
    Do(0x5800_0090), // ldr x16, Value
    Do(0xf900_0203), // str x3, [x16]
    Do(0xf900_d802), // str x2, [x0, #0x1b0]: the replaced one
    Back,
    Value,
]);

/// Every element that the game makes comes here from the drawing function, in x2.
const MADE: (usize, u32, &[Step]) = (0x4b_80c0, 0xd503_237f, &[
    Do(0xd503_237f), // pacibsp: the replaced one
    Do(0xa9bd_7bfd), // stp x29, x30, [sp, #-0x30]!
    Do(0xa901_07e0), // stp x0, x1, [sp, #0x10]
    Do(0xf900_13e2), // str x2, [sp, #0x20]
    Do(0xaa02_03e0), // mov x0, x2
    Do(0xaa1d_03e1), // mov x1, x29
    Do(0x5800_00d0), // ldr x16, Value
    Do(0xd63f_0200), // blr x16
    Do(0xf940_13e2), // ldr x2, [sp, #0x20]
    Do(0xa941_07e0), // ldp x0, x1, [sp, #0x10]
    Do(0xa8c3_7bfd), // ldp x29, x30, [sp], #0x30
    Back,
    Value,
]);

/// A battle panel, or the window with a friend's words, draws: it is in x0.
const OBJECT: &[Step] = &[
    Do(0xd503_237f), // pacibsp: the replaced one
    Do(0x5800_0070), // ldr x16, Value
    Do(0xf900_0200), // str x0, [x16]
    Back,
    Value,
];
const PANEL_FROM: (usize, u32, &[Step]) = (0xa0_7300, 0xd503_237f, OBJECT);
const ASSIST_FROM: (usize, u32, &[Step]) = (0x11b_9c60, 0xd503_237f, OBJECT);

fn branch(from: usize, to: usize) -> u32 {
    0x1400_0000 | (to.wrapping_sub(from) >> 2) as u32 & 0x03ff_ffff
}

/// The changes, with the bridges from `room` on (8-aligned).
fn bridges(mut room: usize, values: [u64; 8]) -> Vec<Word> {
    let mut out = Vec::new();
    for ((at, was, steps), value) in [REMEMBER, RECTANGLE, SHAPE, PICTURE, SETUP, MADE, PANEL_FROM, ASSIST_FROM].into_iter().zip(values) {
        out.push(Word { at, was, now: branch(at, room) });
        for s in steps {
            let words = match s {
                Do(w) => vec![*w],
                Back => vec![branch(room, at + 4)],
                Value => vec![value as u32, (value >> 32) as u32],
            };
            for now in words {
                out.push(Word { at: room, was: 0, now });
                room += 4;
            }
        }
    }
    out
}

/// Everything to change in main, which is at `base` and whose code ends at `text_end`, for a picture of this size; empty for 16:9.
pub fn words(size: (i32, i32), base: u64, text_end: usize) -> Vec<Word> {
    BASE.store(base, Relaxed);
    CUTOUT.store(crate::env::int("DM_UE_OUTPUT_CUTOUT", 0).max(0) as u32, Relaxed);
    let mut all = output::words(size);
    if !all.is_empty() {
        all.extend(bridges(text_end.next_multiple_of(16), [
            CONTEXT.as_ptr() as u64,
            vertices as *const () as u64,
            vertices as *const () as u64,
            picture as *const () as u64,
            ELEMENT.as_ptr() as u64,
            made as *const () as u64,
            PANEL.as_ptr() as u64,
            ASSIST.as_ptr() as u64,
        ]));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const TALL: Fit = Fit { target: [1240, 1080], layout: [1920.0, 1672.0], offset: [0.0, 0.354] };
    const WIDE: Fit = Fit { target: [2400, 1080], layout: [2400.0, 1080.0], offset: [0.2, 0.0] };
    const SAME: Fit = Fit { target: [1920, 1080], layout: [1920.0, 1080.0], offset: [0.0, 0.0] };

    fn quad(x: [f32; 2], y: [f32; 2]) -> [Vertex; 4] {
        [[x[0], y[0]], [x[0], y[1]], [x[1], y[0]], [x[1], y[1]]].map(|[a, b]| {
            let mut v = [0.5; 12];
            (v[0], v[1]) = (a, b);
            v
        })
    }

    fn widened(x: [f32; 2], y: [f32; 2], fit: &Fit) -> [[i32; 2]; 2] {
        let mut v = quad(x, y);
        widen(&mut v, fit);
        assert!(v.iter().all(|p| p[2..] == [0.5; 10]));
        [0, 1].map(|i| [v[0][i].round() as i32, v[3][i].round() as i32])
    }

    #[test]
    fn a_background_covers_the_target() {
        let (all, down) = ([0.0, 1920.0], [0.0, 1080.0]);
        assert_eq!(widened(all, down, &TALL), [[-526, 2446], [-296, 1376]]);
        assert_eq!(widened(all, down, &WIDE), [[-240, 2160], [-135, 1215]]);
        assert_eq!(widened([0.0, 2048.0], [0.0, 2048.0], &TALL), [[-526, 2644], [-296, 2875]], "a larger one too");
        assert_eq!(widened(all, down, &SAME), [[0, 1920], [0, 1080]]);
    }

    #[test]
    fn a_strip_along_an_edge_reaches_the_targets_edge() {
        assert_eq!(widened([0.0, 1920.0], [600.0, 1080.0], &TALL), [[0, 1920], [600, 1376]]);
        assert_eq!(widened([0.0, 1920.0], [0.0, 500.0], &TALL), [[0, 1920], [-296, 500]]);
        assert_eq!(widened([0.0, 300.0], [0.0, 1080.0], &WIDE), [[-240, 300], [0, 1080]]);
    }

    #[test]
    fn the_rest_stays() {
        for (x, y) in [([0.0, 1920.0], [200.0, 600.0]), ([10.0, 1920.0], [0.0, 1080.0]), ([181.0, 1711.0], [354.0, 802.0])] {
            assert_eq!(widened(x, y, &TALL), [x, y].map(|a| a.map(|v| v as i32)));
        }
        let mut v = quad([0.0, 1920.0], [0.0, 1080.0]);
        v[2][0] = 1500.0;
        let was = v;
        widen(&mut v, &TALL);
        assert_eq!(v, was, "not a rectangle");
    }

    /// The game's shape: a rectangle and the same one 1.5 larger on each side.
    fn soft(x: [f32; 2], y: [f32; 2]) -> Vec<Vertex> {
        let wide = |a: [f32; 2]| [a[0] - 1.5, a[1] + 1.5];
        [quad(x, y), quad(wide(x), wide(y))].concat()
    }

    #[test]
    fn a_shape_with_a_smooth_border_is_widened() {
        let mut v = soft([0.0, 1920.0], [0.0, 1080.0]);
        widen(&mut v, &TALL);
        assert!(v[0][1] <= -295.9 && v[3][1] >= 1375.9 && v[4][1] < v[0][1], "{:?}", v.iter().map(|p| p[1]).collect::<Vec<_>>());
        let mut strip = soft([0.0, 1920.0], [700.0, 1080.0]);
        widen(&mut strip, &TALL);
        assert_eq!([strip[0][1], strip[3][1], strip[4][1], strip[7][1]], [700.0, 1376.0, 698.5, 1377.5]);
    }

    #[test]
    fn a_menus_waiting_panel_is_hidden() {
        let gone = |x, y, fit: &Fit, menu| {
            let mut v = soft(x, y);
            change(&mut v, fit, menu, None) && v.iter().all(|p| p[..2] == [0.0; 2])
        };
        let below = ([40.0, 980.0], [1175.0, 1500.0]);
        assert!(gone(below.0, below.1, &TALL, true));
        assert!(gone([0.0, 60.0], [-250.0, -170.0], &TALL, true));
        assert!(gone([-200.0, -10.0], [100.0, 200.0], &WIDE, true));
        assert!(!gone(below.0, below.1, &TALL, false), "a mark in the field stays");
        assert!(!gone(below.0, below.1, &SAME, true));
        assert!(!gone([40.0, 980.0], [1000.0, 1500.0], &TALL, true), "partly inside");
        assert!(!gone([1950.0, 2100.0], [100.0, 200.0], &TALL, true), "off the screen anyway");
        assert_eq!(place([100.0, 720.0], [300.0, 200.0], &TALL, true, None).1, [0.0; 2]);
        assert_eq!(place([100.0, 720.0], [300.0, 200.0], &TALL, false, None).1, [300.0, 200.0]);
    }

    #[test]
    fn a_movie_is_16_by_9_on_every_screen() {
        for (w, h) in screens().into_iter().chain([(1240, 1080), (1920, 1080), (1080, 1240)]) {
            let (at, size, end) = movie([w, h]);
            let target = [w as f32, h as f32];
            assert!((size[0] / size[1] - 16.0 / 9.0).abs() < 0.01, "{w}x{h}: {size:?}");
            assert!((0..2).any(|i| size[i] == target[i]), "{w}x{h}: as large as fits");
            assert!((0..2).all(|i| at[i] >= 0.0 && (at[i] * 2.0 + size[i] - target[i]).abs() <= 1.0), "{w}x{h}: in the middle");
            assert_eq!(end * MOVIE_HEIGHT, 1080.0);
            // and nothing but black around it
            let fit = fitted(w, h);
            let mut v = quad([-1.0, 1921.0], [-1.0, 1089.0]);
            behind(&mut v);
            for i in 0..2 {
                assert!(pixel(v[0][i], i, &fit) <= 0.0 && pixel(v[3][i], i, &fit) >= target[i], "{w}x{h}");
            }
        }
        assert_eq!(movie([1240, 1080]).0, [0.0, 191.0]);
        assert_eq!(movie([1240, 1080]).1, [1240.0, 698.0]);
        // the picture and the rectangle as the game makes them (Pocket DMG, 2026-12-24)
        assert_eq!(mark([0xe7_3f3c].into_iter(), |_| false), MOVIE_MARK);
        assert_eq!(mark([0x102_f818, 0xe7_3f14, 0x367_8f68].into_iter(), |_| false), MOVIE_MARK);
        assert_eq!(mark([0x102_d4e4, 0x11d_551c, 0xe6_4b18].into_iter(), |_| false), 4, "a conversation is none");
        assert_eq!(mark([0x4b_0000].into_iter(), |_| false), 0);
    }

    #[test]
    fn pictures() {
        let whole = |a: ([f32; 2], [f32; 2], bool)| (a.2, a.0.map(|v| v.round() as i32), a.1.map(|v| v.round() as i32));
        let place = |p, s, fit: &Fit| place(p, s, fit, false, None);
        assert_eq!(whole(place([289.0, 183.0], [661.0, 330.0], &TALL)), (false, [289, 374], [661, 330]), "a logo is centred");
        assert_eq!(whole(place([0.0, 0.0], [1240.0, 702.0], &TALL)), (false, [0, 191], [1240, 702]), "a movie too");
        let (at, size, background) = place([0.0, 0.0], [1240.0, 697.0], &TALL);
        assert!(at[0] < -330.0 && at[1] <= 0.0 && at[1] > -3.0 && at[1] + size[1] >= 1080.0, "a background covers all: {at:?} {size:?}");
        assert!(background && (size[0] / size[1] - 1240.0 / 697.0).abs() < 0.001, "and keeps its shape");
        for size in [[1920.0, 1080.0], [1920.0, 1088.0], [300.0, 200.0]] {
            assert_eq!(place([0.0, 0.0], size, &SAME), ([0.0, 0.0], size, false));
        }
    }

    #[test]
    fn an_entry_in_the_background_ends_where_the_game_means() {
        // the System page's first entry, 1240 / 1920 of its size on the screen
        let (position, size) = ([1254.0, 188.0], [366.0, 70.0]);
        let (at, small) = shrink(position, size, TALL.grown());
        let k = 1240.0 / 1920.0;
        let (corner, whole, _) = place([0.0, 0.0], [1240.0, 697.0], &TALL, false, None);
        let (right, _, _) = place(position.map(|p| p * k), size.map(|s| s * k), &TALL, false, None);
        for i in 0..2 {
            assert!((corner[i] + at[i] * whole[i] / AREA[i] - right[i]).abs() < 1.5);
            assert!((small[i] * whole[i] / AREA[i] - size[i] * k).abs() < 0.5);
        }
        assert_eq!(shrink([0.0, 0.0], AREA, TALL.grown()), ([0.0, 0.0], AREA), "the background itself stays");
    }

    #[test]
    fn the_hud_goes_to_the_edges() {
        let [map, date, hints] = [0, 1, 2].map(|i| Some(HUD[i].to));
        let moved = |x, y, fit: &Fit, edge| {
            let mut v = quad(x, y);
            change(&mut v, fit, false, edge);
            [v[0][0], v[0][1], v[3][0] - v[0][0], v[3][1] - v[0][1]].map(|v| v.round() as i32)
        };
        assert_eq!(moved([44.0, 103.0], [1013.0, 1050.0], &TALL, hints), [44, 1309, 59, 37]);
        assert_eq!(moved([1413.0, 1523.0], [30.0, 104.0], &TALL, date), [1413, -266, 110, 74]);
        assert_eq!(moved([0.0, 1920.0], [0.0, 1080.0], &TALL, map), [0, 296, 1920, 1080], "the map's picture is not enlarged");
        assert_eq!(moved([58.0, 442.0], [575.0, 959.0], &WIDE, map), [-182, 575, 384, 384]);
        assert_eq!(moved([1413.0, 1523.0], [30.0, 104.0], &WIDE, date), [1653, 30, 110, 74]);
        assert_eq!(moved([58.0, 442.0], [575.0, 959.0], &SAME, map), [58, 575, 384, 384]);
        // the band behind the date, in pixels
        assert_eq!(place([891.0, 0.0], [348.0, 165.0], &TALL, false, date), ([891.0, 0.0], [348.0, 165.0], false));
    }

    /// How the game fits its area into a target (main 0x4b4338).
    fn fitted(w: i32, h: i32) -> Fit {
        let (s1, s0) = (w as f32, h as f32);
        let high = s1 * AREA[1] / AREA[0];
        let wide = s0 * AREA[0] / AREA[1];
        if high <= s0 {
            Fit { target: [w, h], layout: [AREA[0], (AREA[1] + (s0 - high) * AREA[0] / s1).trunc()], offset: [0.0, (s0 - high) / s0] }
        } else {
            Fit { target: [w, h], layout: [(AREA[0] + (s1 - wide) * AREA[1] / s0).trunc(), AREA[1]], offset: [(s1 - wide) / s1, 0.0] }
        }
    }

    /// Where a point of the area comes out, in pixels: the game's own scaling and centring.
    fn pixel(p: f32, i: usize, fit: &Fit) -> f32 {
        let t = fit.target[i] as f32;
        p * t / fit.layout[i] + fit.offset[i] * t / 2.0
    }

    /// Squares to ultra-wide, small to large: phones, tablets, foldables, handhelds, monitors.
    fn screens() -> Vec<(i32, i32)> {
        let shapes = [(1, 1), (31, 27), (6, 5), (5, 4), (4, 3), (3, 2), (16, 10), (5, 3), (17, 9), (2, 1), (39, 18), (20, 9), (22, 9), (21, 9), (32, 9)];
        [480, 720, 768, 1080, 1200, 1440].iter().flat_map(|h| shapes.map(|(a, b)| ((h * a / b) & !1, *h))).collect()
    }

    #[test]
    fn the_layout_of_the_pocket_dmg_is_the_games() {
        let fit = fitted(1240, 1080);
        assert_eq!(fit.layout, TALL.layout);
        assert!((fit.offset[1] - TALL.offset[1]).abs() < 0.001);
    }

    #[test]
    fn backgrounds_cover_every_screen() {
        for (w, h) in screens() {
            let fit = fitted(w, h);
            let mut v = soft([0.0, 1920.0], [0.0, 1080.0]);
            assert!(change(&mut v, &fit, true, None), "{w}x{h}");
            // a menu's picture comes in whole pixels
            let k = (w as f32 / fit.layout[0]).min(h as f32 / fit.layout[1]);
            let size = [(1920.0 * k).trunc(), (1080.0 * k).trunc()];
            let (at, big, background) = place([0.0, 0.0], size, &fit, false, None);
            assert!(background, "{w}x{h} {size:?}");
            let movie = [size[0], (1088.0 * k).trunc()];
            assert!(!place([0.0, 0.0], movie, &fit, false, None).2, "{w}x{h}: a movie keeps its shape");
            for i in 0..2 {
                let screen = [w, h][i] as f32;
                assert!(pixel(v[0][i], i, &fit) <= 0.6 && pixel(v[3][i], i, &fit) >= screen - 0.6, "{w}x{h}: shape, {i}");
                assert!(at[i] <= 0.5 && at[i] + big[i] >= screen - 0.5, "{w}x{h}: picture {at:?} {big:?}, {i}");
            }
        }
    }

    #[test]
    fn the_hud_keeps_its_margins_on_every_screen() {
        // hints, date: a corner of each and the area's corner next to it
        let parts = [(HUD[2].to, [44.0, 1050.0], [0.0, 1080.0]), (HUD[1].to, [1893.0, 27.0], [1920.0, 0.0])];
        for (w, h) in screens() {
            let fit = fitted(w, h);
            let k = (w as f32 / fit.layout[0]).min(h as f32 / fit.layout[1]);
            for (to, point, corner) in parts {
                for cutout in [0.0, 90.0] {
                    let shift = fit.shift(to, cutout);
                    let at = [0, 1].map(|i| pixel(point[i] + shift[i], i, &fit));
                    let screen = [0, 1].map(|i| if to.edge[i] > 0.0 { [w, h][i] as f32 } else { 0.0 });
                    let margin = [0, 1].map(|i| (at[i] - screen[i]).abs());
                    let own = [0, 1].map(|i| (point[i] - corner[i]).abs() * k);
                    assert!((0..2).all(|i| at[i] > 0.0 && at[i] < [w, h][i] as f32), "{w}x{h} {at:?}");
                    assert!((margin[1] - own[1]).abs() < 1.6, "{w}x{h}: {margin:?} {own:?}");
                    // a camera pushes it back, but never further than the game's own place
                    let free = cutout.min(fit.offset[0] * w as f32 / 2.0);
                    assert!((margin[0] - own[0] - free).abs() < 1.6, "{w}x{h}, camera {cutout}: {margin:?} {own:?}");
                }
            }
        }
    }

    #[test]
    fn a_battle_keeps_its_name_and_party_in_the_corners() {
        // as the game calls them (Pocket DMG, 2026-12-24)
        let party = part([0x102_bdcc, 0x102_c02c, 0x121_0234, 0x120_8808, 0x120_77fc].into_iter(), |_| false).unwrap();
        let words = [0x102_f818, 0x11b_9e58, 0xe6_4b18, 0xe4_e544, 0x3b7_7460];
        let [left, right] = [false, true].map(|r| part(words.into_iter(), |w| w == Which::Right(r)).unwrap());
        let portrait = [0xf2_a380, 0x11b_a884, 0xe6_4b18, 0xe4_e544];
        assert_eq!(part(portrait.into_iter(), |w| w == Which::Right(true)), Some(right));
        let panel = [0xa0_cb9c, 0xa0_73e8, 0x1a9_fdec, 0x1ba_1ff0];
        let enemy = part(panel.into_iter(), |w| w == Which::Of("BP_BtlTargetInfo_C")).unwrap();
        assert_eq!(part(panel.into_iter(), |w| w == Which::Of("BP_BtlTargetPanel_C")), None, "the mark on the enemy stays on it");
        for (w, h) in screens() {
            let fit = fitted(w, h);
            // the area's corners of both: the name's top left, the party list's top right
            let at = |i: usize, p: [f32; 2]| {
                let shift = fit.shift(HUD[i].to, 0.0);
                [0, 1].map(|k| pixel(p[k] + shift[k], k, &fit))
            };
            let (name, list, end) = (at(enemy, [47.0, 52.0]), at(party, [1889.0, 297.0]), at(party, [1889.0, 1035.0]));
            let k = (w as f32 / fit.layout[0]).min(h as f32 / fit.layout[1]);
            assert!((name[0] - 47.0 * k).abs() < 1.6 && (name[1] - 52.0 * k).abs() < 1.6, "{w}x{h} {name:?}");
            assert!((w as f32 - list[0] - 31.0 * k).abs() < 1.6, "{w}x{h} {list:?}");
            assert!((list[1] - 297.0 * k).abs() < 1.6 && end[1] < h as f32, "{w}x{h} {list:?} {end:?}");
            // the words above it: their text box ends at 208, and the portrait is cut off where the area ends
            let (box_end, cut) = (at(right, [1855.0, 208.0]), at(right, [1798.0, 0.0]));
            assert!(box_end[1] < list[1] && cut[1].abs() < 0.6, "{w}x{h} {box_end:?} {cut:?}");
            assert!((box_end[0] - at(party, [1855.0, 0.0])[0]).abs() < 0.6, "{w}x{h}: they move together");
            assert!(at(left, [0.0, 0.0])[0].abs() < 0.6, "{w}x{h}");
        }
        assert_eq!(fitted(1920, 1080).shift(HUD[party].to, 0.0), [0.0, 0.0], "16:9 stays the game's own");
    }

    #[test]
    fn a_panel_is_known_by_its_classes_names() {
        // two blocks of names: a 16-bit head (length << 6, 1 for UTF-16) and the text
        let mut names = [vec![0u8; 64], vec![0u8; 64]];
        let mut put = |block: usize, at: usize, head: u16, s: &str| {
            names[block][at..at + 2].copy_from_slice(&head.to_le_bytes());
            names[block][at + 2..at + 2 + s.len()].copy_from_slice(s.as_bytes());
        };
        put(0, 4, 5 << 6, "Panel");
        put(1, 10, 18 << 6, "BP_BtlTargetInfo_C");
        put(1, 40, 3 << 6 | 1, "W");
        let blocks = [names[0].as_ptr(), names[1].as_ptr(), std::ptr::null()];
        let object = |class: &[u64; 5], outer: *const u64| [0, 0, class.as_ptr() as u64, 0, outer as u64];
        let class = |id: u64| [0, 0, 0, id, 0u64];
        // the upper half of a name is its number, not part of the text
        let (panel, info, wide, gone) = (class(2), class(7 << 32 | 1 << 16 | 5), class(1 << 16 | 20), class(2 << 16));
        let level = object(&wide, std::ptr::null());
        let actor = object(&info, level.as_ptr());
        let component = object(&panel, actor.as_ptr());
        let of = |o: *const u64| unsafe { classes(blocks.as_ptr(), o.cast()) };
        assert_eq!(of(component.as_ptr()), [Some(&b"Panel"[..]), Some(b"BP_BtlTargetInfo_C"), None]);
        assert_eq!(of(actor.as_ptr()), [Some(&b"BP_BtlTargetInfo_C"[..]), None, None]);
        assert_eq!(of(object(&gone, std::ptr::null()).as_ptr()), [None; 3]);
        assert_eq!(of(std::ptr::null()), [None; 3]);
    }

    #[test]
    fn a_portrait_ends_where_every_screen_ends() {
        // as the game calls them (Pocket DMG, 2026-12-24): the text box, the portrait and its shadow
        let to = |calls: &[u64]| part(calls.iter().copied(), |_| false).map(|i| HUD[i].to).unwrap();
        let talk = to(&[0x102_d4e4, 0x11d_551c, 0xe6_4b18, 0xe4_e544, 0x3b7_7460, 0x367_8f68]);
        for portrait in [[0xf2_a380, 0xf2_c05c], [0xf2_a550, 0xf2_c150]] {
            let p = to(&[portrait[0], portrait[1], 0xf2_b2ec, 0x3b7_7460, 0x367_8f68]);
            assert_eq!((p.edge, p.under), (talk.edge, talk.under), "they move together");
        }
        // answers, whose function the manager calls directly
        assert_eq!(to(&[0x102_d4e4, 0x11d_2cc8, 0xe4_e544, 0x3b7_7460]).edge, talk.edge);
        // a question in the middle of the screen (UMsgProcWindow_System) stays there
        assert_eq!(part([0x100_fc30, 0x11d_78f0, 0x11d_7558, 0xe6_4b18, 0xe4_e544, 0x3b7_7460].into_iter(), |_| false), None);
        for (w, h) in screens() {
            let fit = fitted(w, h);
            for cutout in [0.0, 90.0] {
                let shift = fit.shift(talk, cutout);
                let (left, bottom) = (pixel(shift[0], 0, &fit), pixel(1080.0 + shift[1], 1, &fit));
                assert!(left.abs() < 0.6 && (bottom - h as f32).abs() < 0.6, "{w}x{h}: {left} {bottom}");
                // the end of the text box stays on the screen
                assert!(pixel(1580.0 + shift[0], 0, &fit) < w as f32, "{w}x{h}");
            }
        }
    }

    #[test]
    fn entries_in_a_background_fit_on_every_screen() {
        for (w, h) in screens() {
            let fit = fitted(w, h);
            let k = (w as f32 / fit.layout[0]).min(h as f32 / fit.layout[1]);
            let whole = [(1920.0 * k).trunc(), (1080.0 * k).trunc()];
            let (corner, size, _) = place([0.0, 0.0], whole, &fit, false, None);
            let (at, _) = shrink([1254.0, 188.0], [366.0, 70.0], fit.grown());
            for (i, p) in [1254.0, 188.0].into_iter().enumerate() {
                let (is, should) = (corner[i] + at[i] * size[i] / AREA[i], pixel(p, i, &fit));
                assert!((is - should).abs() < 2.0, "{w}x{h}: {is} for {should}");
            }
        }
    }

    #[test]
    fn an_element_is_marked_with_the_part_that_makes_it() {
        assert_eq!(part([0x3b8_cfc4, 0x102_b2f4].into_iter(), |_| false), None);
        assert_eq!(part([0x102_b2f4, 0x112_eb70, 0x112_c148, 0x3b8_cfc4].into_iter(), |_| false), Some(0));
        assert_eq!(part([0x114_5a14].into_iter(), |_| false), Some(1));
        assert_eq!(part([0x114_8eb8, 0x114_8200].into_iter(), |_| false), Some(2));
        // three frames as the game leaves them, one address signed; main at 0 as in every test
        let mut frames = [[0u64; 2]; 3];
        for (i, back) in [0x102_b2f4u64, 0x55aa_0080_0114_5a14, 0x3b8_cfc4].into_iter().enumerate() {
            let next = if i < 2 { &frames[i + 1] as *const _ as u64 } else { 0 };
            frames[i] = [next, back];
        }
        let mut element = [7u32; 42];
        unsafe { made(element.as_mut_ptr().cast(), frames.as_ptr().cast()) };
        assert_eq!((element[ELEMENT_MARK / 4], element[4], element[6]), (2, 7, 7));
        unsafe { made(element.as_mut_ptr().cast(), std::ptr::null()) };
        assert_eq!(element[ELEMENT_MARK / 4], 0, "and the mark goes when the element is used again");
    }

    #[test]
    fn a_bridge_returns_behind_its_branch() {
        let words = bridges(0x563_8120, [0x11_2233_4455, 2, 3, 4, 5, 6, 7, 8]);
        let target = |w: &Word| w.at as i64 + i64::from((w.now << 6) as i32 >> 6) * 4;
        for at in [REMEMBER.0, RECTANGLE.0, SHAPE.0, PICTURE.0, SETUP.0, MADE.0, PANEL_FROM.0, ASSIST_FROM.0] {
            let there = words.iter().find(|w| w.at == at).unwrap();
            assert_eq!(there.now >> 26, 5);
            let start = target(there) as usize;
            assert!(words.iter().any(|w| w.at == start && w.was == 0));
            assert!(words.iter().any(|w| w.at >= start && w.now >> 26 == 5 && target(w) as usize == at + 4));
        }
        let mut found = Vec::new();
        for w in words.iter().filter(|w| w.now & 0xff00_001f == 0x5800_0010) {
            let at = w.at + ((w.now >> 5 & 0x7_ffff) as usize) * 4;
            let half = |a| words.iter().find(|w| w.at == a).unwrap().now as u64;
            assert_eq!(at % 8, 0);
            found.push(half(at) | half(at + 4) << 32);
        }
        assert_eq!(found, [0x11_2233_4455, 2, 3, 4, 5, 6, 7, 8]);
        assert!(self::words((1920, 1080), 0, 0x563_8120).is_empty());
    }
}
