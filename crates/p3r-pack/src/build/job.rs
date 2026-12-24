//! The translator's job for one shader, as the original driver makes it: the instructions of its code
//! area, the constant segment behind them, what its control section says about a compute shader's constant
//! layout, the facts and this device's answers.

use crate::input::{Error, Result};
use crate::shaders::facts::Facts;
use crate::shaders::record::{is_nvn2, u32_at};
use crate::shaders::{Shader, Stage};
use p3r_shader::job::{Job, Json};
use std::fmt::Write as _;

// The answers of this target (dmsh_abi_vk.h): Adreno's 64 lanes, storage buffers bound at an aligned-down
// address, the translator doing geometry passthrough itself, and the gather coordinate bias in bits.
pub const SUBGROUP_SIZE: u32 = 64;
pub const SSBO_ALIGN: u32 = 64;
pub const SHARED_MAX: u32 = 32768;
pub const GATHER_BIAS: u32 = 8;

pub struct Made {
    pub job: Job,
    /// The bytes of the job's code file.
    pub code: Vec<u8>,
}

/// `facts` is `None` for a shader the answer table lacks. `code_path` is written into the job as it is.
pub fn make(shader: &Shader, facts: Option<&Facts>, code_path: String) -> Result<Made> {
    let fail = |why: &str| Error(format!("shader {}: {why}", shader.key));
    let ctl = &shader.ctl;
    if !is_nvn2(ctl) {
        return Err(fail("not an NVN2 control section"));
    }
    let word = |at| u32_at(ctl, at).map_or(0, |v| v as usize);
    // the c1 segment lies between the instructions' rounded end and the code area's
    let (from, to) = (word(0x40), word(0x44));
    let c1 = if from <= to && to <= shader.code.len() { shader.code[from..to].to_vec() } else { Vec::new() };
    let code = shader.code[..word(0x38).min(shader.code.len())].to_vec();
    // compute: uniform, storage and texture entries, the size, push constant bytes, separate textures and
    // samplers, from which the translator lays out c[0]
    let nvn2_cs = if shader.stage == Stage::Compute {
        let c: &[u8; 0xbc] = ctl.first_chunk().ok_or_else(|| fail("the control section is too short"))?;
        let at = |i: usize| u32::from(c[i]);
        Some([at(0xb1), at(0xb2), at(0xb3), at(0xba) | at(0xbb) << 8, at(0xa9) * 4, at(0xb4), at(0xb5)])
    } else {
        None
    };
    let job = Job {
        key: shader.key.clone(),
        stage: shader.stage.short().to_string(),
        code: code_path,
        tex: Vec::new(),
        img: Vec::new(),
        attr: Vec::new(),
        fout: Vec::new(),
        c1,
        arch: Some("sm86".to_string()),
        nvn2_cs,
        debug: true,
        reduced: true,
        no_facts: facts.is_none(),
        local: facts.and_then(|f| f.local),
        shared: facts.and_then(|f| f.shared),
        subgroup_size: Some(SUBGROUP_SIZE),
        ssbo_align: Some(SSBO_ALIGN),
        gs_passthrough: Some(false),
        shared_max: Some(SHARED_MAX),
        gather_bias: Some(GATHER_BIAS),
    };
    Ok(Made { job, code })
}

fn string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            c => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

fn value(out: &mut String, v: &Json) {
    match v {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Int(n) => {
            let _ = write!(out, "{n}");
        }
        Json::Str(s) => string(out, s),
        Json::Array(a) => {
            out.push('[');
            for (i, v) in a.iter().enumerate() {
                out.push_str(if i == 0 { "" } else { ", " });
                value(out, v);
            }
            out.push(']');
        }
        Json::Object(o) => {
            out.push('{');
            for (i, (k, v)) in o.iter().enumerate() {
                out.push_str(if i == 0 { "" } else { ", " });
                string(out, k);
                out.push_str(": ");
                value(out, v);
            }
            out.push('}');
        }
    }
}

/// The job as one object, in the spacing of the original's files (Python's `json.dump`).
pub fn json(job: &Job) -> String {
    let mut out = String::new();
    value(&mut out, &job.to_json());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shaders::record::testing::ctl;

    #[test]
    fn a_compute_job_and_its_text() {
        let mut c = ctl(0xd8, 0x20);
        c[0x38] = 0x10;
        c[0x40] = 0x1e;
        for (at, v) in [(0xa9, 3), (0xb1, 1), (0xb2, 2), (0xb3, 3), (0xb4, 4), (0xb5, 5), (0xba, 1), (0xbb, 2)] {
            c[at] = v;
        }
        let s = Shader { key: "k".into(), stage: Stage::Compute, ctl: c, code: (0..32).collect() };
        let made = make(&s, Some(&Facts { local: Some([8, 8, 1]), shared: Some(0) }), "k.bin".into()).unwrap();
        assert_eq!(made.code, (0..16).collect::<Vec<u8>>());
        assert_eq!(
            json(&made.job),
            "{\"key\": \"k\", \"stage\": \"cs\", \"code\": \"k.bin\", \"tex\": {}, \"img\": {}, \"attr\": {}, \"fout\": {}, \"c1\": \"1e1f\", \"arch\": \"sm86\", \
             \"nvn2_cs\": [1, 2, 3, 513, 12, 4, 5], \"debug\": true, \"reduced\": true, \"local\": [8, 8, 1], \"shared\": 0, \"subgroup_size\": 64, \"ssbo_align\": 64, \
             \"gs_passthrough\": false, \"shared_max\": 32768, \"gather_bias\": 8}"
        );
        let none = make(&Shader { stage: Stage::Pixel, ..s.clone() }, None, "k.bin".into()).unwrap();
        assert!(json(&none.job).contains("\"reduced\": true, \"no_facts\": true, \"subgroup_size\""));
        // damaged sizes cut or empty the slices, and a short section is an error
        let mut bad = s.clone();
        bad.ctl[0x38..0x48].fill(0xff);
        assert_eq!(make(&bad, None, String::new()).unwrap().code.len(), 32);
        bad.ctl.truncate(0xbb);
        assert!(make(&bad, None, String::new()).is_err());
        bad.ctl.truncate(8);
        assert!(make(&bad, None, String::new()).is_err());
    }
}
