//! The pack's translator: `p3r_shader::translate`.

use super::library::Translator;
use p3r_shader::job::Job;
use p3r_shader::translate;

pub struct Xlate;

impl Translator for Xlate {
    fn id(&self) -> String {
        translate::id()
    }

    fn translate(&self, job: &Job, code: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
        translate::translate(job, code).map_err(|e| e.0)
    }
}
