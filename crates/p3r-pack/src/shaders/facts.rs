//! What the translator asks about a shader and the code does not say: for this game, a compute shader's
//! thread group and shared memory. The profile's `shader_facts.tsv` has them; for a captured shader they
//! are read from its control section.

use super::record::u32_at;
use super::{Shader, Stage};
use crate::input::{Error, Result};
use p3r_shader::job::Json;
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Facts {
    pub local: Option<[u32; 3]>,
    pub shared: Option<u32>,
}

fn number(v: &Json) -> Option<u32> {
    match v {
        Json::Int(n) => u32::try_from(*n).ok(),
        _ => None,
    }
}

fn parse(text: &str) -> Result<Facts> {
    let bad = |why: &str| Error(why.to_string());
    let Json::Object(fields) = Json::parse(text).map_err(|e| Error(e.0))? else {
        return Err(bad("not an object"));
    };
    let mut facts = Facts::default();
    for (name, v) in fields {
        match (name.as_str(), &v) {
            ("local", Json::Array(a)) => {
                let n: Option<Vec<u32>> = a.iter().map(number).collect();
                facts.local = Some(n.and_then(|n| n.try_into().ok()).ok_or_else(|| bad("a bad thread group"))?);
            }
            ("shared", _) => facts.shared = Some(number(&v).ok_or_else(|| bad("a bad shared size"))?),
            // the other facts of the original (tex, img, attr, fout, mesh) do not occur in this game
            _ => return Err(Error(format!("the fact \"{name}\" is not known"))),
        }
    }
    Ok(facts)
}

/// `key <TAB> JSON` rows.
pub fn table(text: &str) -> Result<HashMap<String, Facts>> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (key, json) = l.split_once('\t').ok_or_else(|| Error(format!("shader_facts.tsv: a row without a tab: {l}")))?;
            let facts = parse(json).map_err(|e| Error(format!("shader_facts.tsv: {key}: {e}")))?;
            Ok((key.to_string(), facts))
        })
        .collect()
}

pub fn load(folder: &Path) -> Result<HashMap<String, Facts>> {
    let file = folder.join("shader_facts.tsv");
    table(&std::fs::read_to_string(&file).map_err(|e| Error(format!("cannot read {}: {e}", file.display())))?)
}

/// The facts of a shader from its own control section, as the split writes them into its table: none but
/// for compute.
pub fn of_control(shader: &Shader) -> Result<Option<Facts>> {
    if shader.stage != Stage::Compute {
        return Ok(None);
    }
    let fail = |why: &str| Error(format!("compute shader {}: {why}", shader.key));
    let word = |at| u32_at(&shader.ctl, at).ok_or_else(|| fail("the control section is too short"));
    let local = [word(0x58)?, word(0x5c)?, word(0x60)?];
    if local.contains(&0) {
        return Err(fail("control +0x58 thread group is 0"));
    }
    let shared = word(0x64)?.checked_next_multiple_of(16).ok_or_else(|| fail("the shared memory size is impossible"))?;
    Ok(Some(Facts { local: Some(local), shared: Some(shared) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_and_control_sections() {
        let t = table("# c\naa\t{\"local\":[8,8,1],\"shared\":32}\n").unwrap();
        assert_eq!(t["aa"], Facts { local: Some([8, 8, 1]), shared: Some(32) });
        for bad in ["aa\t{\"tex\":{}}", "aa\t{\"local\":[8]}", "aa\t[", "aa"] {
            assert!(table(bad).is_err(), "{bad}");
        }
        let mut ctl = vec![0; 0xd8];
        for (at, v) in [(0x58, 4u32), (0x5c, 2), (0x60, 1), (0x64, 17)] {
            ctl[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut s = Shader { key: "k".into(), stage: Stage::Compute, ctl, code: vec![] };
        assert_eq!(of_control(&s).unwrap(), Some(Facts { local: Some([4, 2, 1]), shared: Some(32) }));
        s.ctl[0x58] = 0;
        assert!(of_control(&s).is_err());
        s.stage = Stage::Pixel;
        assert_eq!(of_control(&s).unwrap(), None);
    }
}
