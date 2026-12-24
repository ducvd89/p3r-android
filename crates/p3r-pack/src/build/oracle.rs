//! The translator of the Mac's proofs: the original translator's saved output (`all/out`, and
//! `passes-out/retrans` for a second translation). `P3R_ORACLE_DAMAGE` = `key[:panic|error|junk],...`
//! makes it fail or lie for those shaders.

use super::library::Translator;
use p3r_shader::job::Job;
use std::path::PathBuf;

pub struct Oracle {
    folder: PathBuf,
    damage: Vec<(String, String)>,
}

impl Oracle {
    pub fn new(folder: PathBuf, damage: &str) -> Oracle {
        let damage = damage
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.split_once(':').map_or((s.to_string(), "junk".to_string()), |(k, how)| (k.to_string(), how.to_string())))
            .collect();
        Oracle { folder, damage }
    }
}

impl Translator for Oracle {
    fn id(&self) -> String {
        "oracle".into()
    }

    fn translate(&self, job: &Job, _code: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
        let how = self.damage.iter().find(|(k, _)| *k == job.key).map(|(_, how)| how.as_str());
        match how {
            Some("panic") => panic!("the oracle was told to panic"),
            Some("error") => return Err("the oracle was told to fail".into()),
            _ => {}
        }
        let dir = if job.attr.is_empty() { self.folder.join("all/out") } else { self.folder.join("passes-out/retrans").join(&job.key) };
        let read = |end: &str| {
            let p = dir.join(format!("{}{end}", job.key));
            std::fs::read(&p).map_err(|e| format!("no oracle output: {e}"))
        };
        let (mut spirv, res) = (read(".spv")?, read(".res.json")?);
        if how == Some("junk") {
            spirv.truncate(spirv.len() / 2);
        }
        Ok((spirv, res))
    }
}
