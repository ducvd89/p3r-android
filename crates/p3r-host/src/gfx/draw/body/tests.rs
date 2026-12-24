use super::*;
use crate::gfx::vk::VkPipelineLayout;

fn state() -> Box<crate::gfx::draw::Draw> {
    crate::gfx::draw::Draw::boxed()
}

fn env(s: &str) -> impl FnOnce() -> Option<String> {
    let s = s.to_string();
    move || Some(s)
}

#[test]
fn skip_fs_reads_hex_keys_when_the_switches_change() {
    let mut d = state();
    let b = &mut d.body;
    assert!(b.skip_fs(1, env("1a,0xFF 2b,zz,3c"), 0x1a));
    // the same generation: the environment is not read
    assert!(b.skip_fs(1, || panic!("read again"), 0xff));
    assert!(b.skip_fs(1, || panic!("read again"), 0x2b));
    // the list ends at the first thing that is no number
    assert!(!b.skip_fs(1, || panic!("read again"), 0x3c));
    assert!(!b.skip_fs(2, || None, 0x1a));
    assert!(!b.skip_fs(3, env(""), 0));
    // eight keys
    assert!(b.skip_fs(4, env("1,2,3,4,5,6,7,8,9"), 8));
    assert!(!b.skip_fs(4, env("1"), 9));
    // strtoull: leading blanks, a sign, saturation
    assert!(b.skip_fs(5, env("  -1"), u64::MAX));
    assert!(b.skip_fs(6, env("11111111111111111"), u64::MAX));
    // "0x" with no digit after it is a 0 and a separator
    assert!(b.skip_fs(7, env("0x,5"), 0));
}

#[test]
fn the_layout_is_made_once_for_the_same_shaders() {
    let mut d = state();
    let b = &mut d.body;
    let lay = |n: u64| Layout { layout: VkPipelineLayout(n), set0: Default::default(), push: 1, ndesc: 2 };
    let mut sh = [std::ptr::null_mut(); NSTAGE];
    sh[0] = 16 as *mut Shader;
    assert_eq!(b.layout(&sh, || Some(lay(1))).map(|l| l.layout.0), Some(1));
    assert_eq!(b.layout(&sh, || panic!("made again")).map(|l| l.layout.0), Some(1));
    sh[1] = 32 as *mut Shader;
    assert!(b.layout(&sh, || None).is_none());
    // a failure forgets the old one too
    sh[1] = std::ptr::null_mut();
    assert_eq!(b.layout(&sh, || Some(lay(3))).map(|l| l.layout.0), Some(3));
}

#[test]
fn one_draw_in_sixteen_is_timed_and_a_phase_counts_after_the_one_before() {
    let mut d = state();
    let b = &mut d.body;
    let timed: Vec<bool> = (0..32).map(|_| b.sample()).collect();
    assert_eq!(timed.iter().filter(|&&t| t).count(), 2);
    assert!(timed[15] && timed[31]);
    let mut t = Times::default();
    b.tick = 15;
    assert!(b.sample());
    b.mark(&mut t, 0, 100);
    b.mark(&mut t, 1, 130);
    // a phase was left out: its time goes nowhere
    b.mark(&mut t, 3, 190);
    b.mark(&mut t, 4, 200);
    assert_eq!(t.pt, [30, 0, 0, 10, 0, 0, 0, 0, 0]);
    // a new timed draw does not count from the last one's mark
    b.tick = 15;
    assert!(b.sample());
    b.mark(&mut t, 5, 999);
    assert_eq!(t.pt[4], 0);
}
