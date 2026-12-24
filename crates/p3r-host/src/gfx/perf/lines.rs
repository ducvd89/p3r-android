//! The pace lines' texts, word for word as the C writes them. One function per line, from a struct of
//! plain numbers, so a test can check the words and the C's rounding of them.

use super::pace::{MAX_ITV, Pace, Thr};

/// C's `%.*f`: NaN as "nan" and an infinity as "inf", where Rust writes "NaN" and "inf".
fn f(x: f64, places: usize) -> String {
    if x.is_nan() {
        return if x.is_sign_negative() { "-nan".into() } else { "nan".into() };
    }
    format!("{x:.places$}")
}

/// `"1 40 %, 2 60 %"`: the frames at each present interval and their share of the window; "none" with
/// no frames at all.
pub fn intervals(p: &Pace) -> String {
    let t: u32 = p.itv.iter().sum();
    if t == 0 {
        return "none".to_owned();
    }
    let mut s = String::new();
    // 1..=MAX_ITV in order, then the frames that are none of them.
    for k in (1..=MAX_ITV).chain([0]) {
        if p.itv[k] == 0 {
            continue;
        }
        if !s.is_empty() {
            s.push_str(", ");
        }
        let share = f(100.0 * f64::from(p.itv[k]) / f64::from(t), 0);
        if k == 0 {
            s.push_str(&format!("other {share} %"));
        } else {
            s.push_str(&format!("{k} {share} %"));
        }
    }
    s
}

/// The pace line: what decides a dynamic interval's frame rate over the window.
#[allow(clippy::too_many_arguments)]
pub fn pace(
    frame: u64,
    seconds: f64,
    itv: &str,
    fps: f64,
    gpu: [f64; 2],
    span: [f64; 2],
    rec_ms: f64,
    cpu_ms: f64,
    draws: f64,
    floor: &str,
    adpf: &str,
    window_fps: i32,
    panel_hz: f64,
    thermal: i32,
    headroom: f64,
    cpus: &str,
    gpus: &str,
) -> String {
    format!(
        "pace up to frame {frame} ({seconds} s): interval {itv}; {fps} fps; GPU busy p50/p90 {gpu0}/{gpu1} ms, recording start to GPU end p50/p90 {span0}/{span1} ms; replay recording {rec} ms a frame (its CPU {cpu}), {draws} draws; GPU clock floor {floor}; ADPF {adpf}; window {window_fps} fps, panel {hz} Hz; thermal {thermal}, headroom {head}; CPU MHz {cpus}; GPU MHz {gpus}",
        seconds = f(seconds, 1),
        fps = f(fps, 1),
        gpu0 = f(gpu[0], 1),
        gpu1 = f(gpu[1], 1),
        span0 = f(span[0], 1),
        span1 = f(span[1], 1),
        rec = f(rec_ms, 1),
        cpu = f(cpu_ms, 1),
        draws = f(draws, 0),
        hz = f(panel_hz, 2),
        head = f(headroom, 2)
    )
}

/// Where a thread's wall time went, for the cost line's "replay thread" and "encoder" parts.
pub fn thread_time(d: &Thr, frames: f64) -> String {
    format!(
        "on a core {} ms, waited for a core {} ms, {} blocked / {} preempted switches",
        f(d.run_ns as f64 / 1e6 / frames, 1),
        f(d.wait_ns as f64 / 1e6 / frames, 1),
        f(d.vol as f64 / frames, 0),
        f(d.invol as f64 / frames, 0)
    )
}

/// The cost line's parts a frame.
pub struct Cost {
    pub frame: u64,
    pub rec_ms: f64,
    pub draws_ms: f64,
    pub prep_ms: f64,
    pub begin_ms: f64,
    pub slot_ms: f64,
    pub commit_ms: f64,
    pub enc_ms: f64,
    pub up_ms: f64,
    pub sub_ms: f64,
    pub submits_per_frame: f64,
    pub submit_lock_ms: f64,
    pub submit_call_ms: f64,
    /// The queue lock held by the present, its two halves, and by the GPU clock floor.
    pub present_ms: f64,
    pub present_submit_ms: f64,
    pub present_khr_ms: f64,
    pub gpu_floor_ms: f64,
    pub replay: String,
    pub encoder: String,
    pub enc_calls: String,
    pub draw_path: String,
}

/// The second pace line: where the recording's time goes.
pub fn cost(c: &Cost) -> String {
    let other = c.rec_ms - c.draws_ms - c.prep_ms - c.begin_ms - c.commit_ms;
    format!(
        "pace cost up to frame {}, a frame: recording {} ms = draws {} + texture prepare {} + submission start {} (waiting for a command buffer slot's GPU work {}, the rest {}) + commit {} (encoder drain {}, uploads {}, queue submit {}) + other records {}; all queue submits {} a frame: their lock {} ms, the driver {} ms; the lock held by the present {} ms (its submit {}, vkQueuePresentKHR {}) and the GPU clock floor {}; replay thread {}; encoder {}; encoder calls ms (count): {}; {}",
        c.frame,
        f(c.rec_ms, 1),
        f(c.draws_ms, 1),
        f(c.prep_ms, 1),
        f(c.begin_ms, 1),
        f(c.slot_ms, 1),
        f(c.begin_ms - c.slot_ms, 1),
        f(c.commit_ms, 1),
        f(c.enc_ms, 1),
        f(c.up_ms, 1),
        f(c.sub_ms, 1),
        f(other, 1),
        f(c.submits_per_frame, 1),
        f(c.submit_lock_ms, 1),
        f(c.submit_call_ms, 1),
        f(c.present_ms, 1),
        f(c.present_submit_ms, 1),
        f(c.present_khr_ms, 1),
        f(c.gpu_floor_ms, 1),
        c.replay,
        c.encoder,
        c.enc_calls,
        c.draw_path
    )
}

/// The ADPF feature query's line.
pub fn features(list: &str, gpu: bool) -> String {
    format!("ADPF features: {list}; report with GPU time {}", if gpu { "yes" } else { "no" })
}

/// What the replay side spent or waited since the last game frame (`mtl_frame_extra`). Every counter is
/// a difference of two readings, taken as the C's unsigned ones: a counter that went back wraps.
#[allow(clippy::too_many_arguments)]
pub fn frame_extra(
    room_ms: f64,
    sub_ms: f64,
    cpu_ms: f64,
    enc_ms: f64,
    save_ms: f64,
    pw_ms: f64,
    place_ms: f64,
    pools: u64,
    place_mb: f64,
    give_ms: f64,
    wait_rec_ms: f64,
    wait_other_ms: f64,
    new_images: u64,
    new_ms: f64,
    kept_ms: f64,
    fill_ms: f64,
    skipped: u64,
) -> String {
    format!(
        "game waited for the replay worker {} ms, replay recording {} (its CPU {}), replay waited for the encoder {}, cache save {}, waited for prewarm {}; pool placement {} ms ({pools} pools, {} MB), give-back {} ms, the pool table's lock waited for: replay {}, others {}; new images {new_images}, {} ms with their first content; kept-result pipelines waited for {} ms, pipeline states filled {} ms, skipped draws {skipped}",
        f(room_ms, 1),
        f(sub_ms, 1),
        f(cpu_ms, 1),
        f(enc_ms, 1),
        f(save_ms, 1),
        f(pw_ms, 1),
        f(place_ms, 1),
        f(place_mb, 1),
        f(give_ms, 1),
        f(wait_rec_ms, 1),
        f(wait_other_ms, 1),
        f(new_ms, 1),
        f(kept_ms, 1),
        f(fill_ms, 1)
    )
}

/// The long-frame line's tail (`mtl_gpu_extra`): the GPU's span against its busy time, and the busiest
/// threads the sampler named. `extra` is empty when the answer is not in yet.
pub fn gpu_extra(span_ms: f64, busy_ms: f64, extra: &str) -> String {
    let mut s = if span_ms >= 0.0 && busy_ms >= 0.0 {
        format!(" (busy; span {} ms, {} waiting for the recording)", f(span_ms, 1), f(if span_ms > busy_ms { span_ms - busy_ms } else { 0.0 }, 1))
    } else {
        String::new()
    };
    if !extra.is_empty() {
        s.push_str("; ");
        s.push_str(extra);
    }
    s
}

/// The busiest threads of a long frame, between two readings: "'<name>' <ms>, …".
pub fn busiest(base: &super::threads::Snap, now: &super::threads::Snap, name: impl Fn(i32) -> String) -> String {
    let mut top: [(i32, u64); 3] = [(0, 0); 3];
    for &e in &now.e[..now.n] {
        let prev = base.e[..base.n].iter().find(|p| p.tid == e.tid).map_or(0, |p| p.ns);
        let d = e.ns.saturating_sub(prev);
        if let Some(k) = (0..3).find(|&k| d > top[k].1) {
            for m in (k + 1..3).rev() {
                top[m] = top[m - 1];
            }
            top[k] = (e.tid, d);
        }
    }
    let mut s = format!("busiest threads over {} ms:", f((now.t - base.t) as f64 / 1e6, 0));
    for (k, &(tid, d)) in top.iter().enumerate() {
        if d == 0 {
            break;
        }
        if k != 0 {
            s.push(',');
        }
        s.push_str(&format!(" '{}' {}", name(tid), f(d as f64 / 1e6, 0)));
    }
    s
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::threads::Snap;

    #[test]
    fn nan_prints_as_the_c_writes_it() {
        assert_eq!(f(f64::NAN, 2), "nan");
        assert_eq!(f(-f64::NAN, 2), "-nan");
        assert_eq!(f(f64::INFINITY, 1), "inf");
        assert_eq!(f(1.5, 1), "1.5");
        assert_eq!(f(0.5, 0), "0"); // C's %.0f rounds halves to even
        assert_eq!(f(2.5, 0), "2");
    }

    #[test]
    fn the_interval_list() {
        let mut p = Pace::default();
        assert_eq!(intervals(&p), "none");
        p.itv[2] = 3;
        p.itv[3] = 1;
        assert_eq!(intervals(&p), "2 75 %, 3 25 %");
        p.itv[0] = 2;
        assert_eq!(intervals(&p), "2 50 %, 3 17 %, other 33 %");
    }

    #[test]
    fn the_pace_line() {
        let s = pace(
            1234,
            5.0,
            "2 100 %",
            24.1,
            [31.2, 40.3],
            [48.0, 60.1],
            32.0,
            21.0,
            21000.0,
            "KGSL",
            "span against 16.7 ms",
            30,
            30.0,
            3,
            f64::NAN,
            "2745/3628 3129/4608",
            "680/680",
        );
        assert_eq!(
            s,
            "pace up to frame 1234 (5.0 s): interval 2 100 %; 24.1 fps; GPU busy p50/p90 31.2/40.3 ms, recording start to GPU end p50/p90 48.0/60.1 ms; replay recording 32.0 ms a frame (its CPU 21.0), 21000 draws; GPU clock floor KGSL; ADPF span against 16.7 ms; window 30 fps, panel 30.00 Hz; thermal 3, headroom nan; CPU MHz 2745/3628 3129/4608; GPU MHz 680/680"
        );
    }

    #[test]
    fn a_thread_time() {
        let d = Thr { run_ns: 21_000_000, wait_ns: 3_500_000, vol: 60, invol: 30 };
        assert_eq!(
            thread_time(&d, 30.0),
            "on a core 0.7 ms, waited for a core 0.1 ms, 2 blocked / 1 preempted switches"
        );
    }

    #[test]
    fn the_cost_line() {
        let c = Cost {
            frame: 900,
            rec_ms: 32.0,
            draws_ms: 8.0,
            prep_ms: 4.0,
            begin_ms: 6.0,
            slot_ms: 2.5,
            commit_ms: 5.0,
            enc_ms: 1.0,
            up_ms: 0.5,
            sub_ms: 3.5,
            submits_per_frame: 2.0,
            submit_lock_ms: 1.2,
            submit_call_ms: 0.8,
            present_ms: 4.0,
            present_submit_ms: 3.0,
            present_khr_ms: 1.0,
            gpu_floor_ms: 0.2,
            replay: "on a core 1.0 ms".into(),
            encoder: "off".into(),
            enc_calls: "none".into(),
            draw_path: "no draws timed".into(),
        };
        assert_eq!(
            cost(&c),
            "pace cost up to frame 900, a frame: recording 32.0 ms = draws 8.0 + texture prepare 4.0 + submission start 6.0 (waiting for a command buffer slot's GPU work 2.5, the rest 3.5) + commit 5.0 (encoder drain 1.0, uploads 0.5, queue submit 3.5) + other records 9.0; all queue submits 2.0 a frame: their lock 1.2 ms, the driver 0.8 ms; the lock held by the present 4.0 ms (its submit 3.0, vkQueuePresentKHR 1.0) and the GPU clock floor 0.2; replay thread on a core 1.0 ms; encoder off; encoder calls ms (count): none; no draws timed"
        );
    }

    #[test]
    fn the_features_line() {
        assert_eq!(
            features("sessions 1,power efficiency 1,surface binding 0,graphics pipeline 1,auto CPU 0,auto GPU 1", true),
            "ADPF features: sessions 1,power efficiency 1,surface binding 0,graphics pipeline 1,auto CPU 0,auto GPU 1; report with GPU time yes"
        );
    }

    #[test]
    fn the_frame_extra_line() {
        let s = frame_extra(1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8, 9.0, 10.0, 11.0, 12.0, 13, 14.0, 15.0, 16.0, 17);
        assert_eq!(
            s,
            "game waited for the replay worker 1.0 ms, replay recording 2.0 (its CPU 3.0), replay waited for the encoder 4.0, cache save 5.0, waited for prewarm 6.0; pool placement 7.0 ms (8 pools, 9.0 MB), give-back 10.0 ms, the pool table's lock waited for: replay 11.0, others 12.0; new images 13, 14.0 ms with their first content; kept-result pipelines waited for 15.0 ms, pipeline states filled 16.0 ms, skipped draws 17"
        );
    }

    #[test]
    fn the_gpu_extra_line() {
        assert_eq!(
            gpu_extra(50.0, 30.0, "busiest threads over 100 ms: 'vk-present' 80"),
            " (busy; span 50.0 ms, 20.0 waiting for the recording); busiest threads over 100 ms: 'vk-present' 80"
        );
        assert_eq!(gpu_extra(-1.0, 30.0, ""), "");
        // no span: the busiest still go in, from the start of the buffer
        assert_eq!(gpu_extra(50.0, -1.0, "x"), "; x");
        assert_eq!(gpu_extra(30.0, 30.0, ""), " (busy; span 30.0 ms, 0.0 waiting for the recording)");
    }

    fn snap(t: u64, e: &[(i32, u64)]) -> Snap {
        let mut s = Snap { t, n: e.len(), ..Default::default() };
        for (i, &(tid, ns)) in e.iter().enumerate() {
            s.e[i] = super::super::threads::Entry { tid, ns };
        }
        s
    }

    #[test]
    fn the_busiest_threads() {
        let ms = 1_000_000; // ns in a ms
        let base = snap(1000 * ms, &[(1, 100 * ms), (2, 200 * ms), (3, 300 * ms)]);
        let now = snap(2000 * ms, &[(1, 400 * ms), (2, 200 * ms), (3, 900 * ms), (4, 50 * ms)]);
        let names = |t: i32| match t {
            1 => "vk-present".to_owned(),
            2 => "vk-enc".to_owned(),
            3 => "GameThread".to_owned(),
            _ => "?".to_owned(),
        };
        // 4 was born since the base reading, so all of its time counts
        assert_eq!(
            busiest(&base, &now, names),
            "busiest threads over 1000 ms: 'GameThread' 600, 'vk-present' 300, '?' 50"
        );
    }

    #[test]
    fn the_busiest_stop_at_three() {
        let ms = 1_000_000;
        let base = snap(0, &[]);
        let now = snap(1000 * ms, &[(1, 10 * ms), (2, 20 * ms), (3, 30 * ms), (4, 40 * ms), (5, 50 * ms)]);
        assert_eq!(busiest(&base, &now, |_| "?".into()), "busiest threads over 1000 ms: '?' 50, '?' 40, '?' 30");
    }

    #[test]
    fn a_thread_that_ran_no_more_is_not_named() {
        let ms = 1_000_000;
        let base = snap(0, &[(1, 100 * ms)]);
        let now = snap(1000 * ms, &[(1, 100 * ms)]);
        assert_eq!(busiest(&base, &now, |_| "?".into()), "busiest threads over 1000 ms:");
    }
}