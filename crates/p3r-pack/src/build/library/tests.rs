use super::*;
use crate::build::validate::Unchecked;
use p3r_shader::job::Job;
use p3r_shader::library::write::{Header, Shader as LibShader, Stored, write_library as reference};

struct Broken;

impl Translator for Broken {
    fn id(&self) -> String {
        "broken".into()
    }
    fn translate(&self, job: &Job, _: &[u8]) -> std::result::Result<(Vec<u8>, Vec<u8>), String> {
        match job.key.as_bytes()[15] {
            b'0' => panic!("boom"),
            b'1' => Err("no".into()),
            _ => Ok((vec![1, 2, 3], b"{}".to_vec())),
        }
    }
}

/// Three compute shaders, one of them not to be read.
struct Made;

impl Source for Made {
    fn items(&self) -> Vec<(String, Stage)> {
        (0..4).map(|i| (format!("{i:016x}"), Stage::Pixel)).collect()
    }
    fn read(&self, keys: &BTreeSet<&str>, sink: &mut dyn FnMut(&str, Result<Shader>) -> Result<()>) -> Result<()> {
        for key in keys {
            let mut ctl = vec![0; 0xd8];
            ctl[..4].copy_from_slice(&0x9876_1234u32.to_le_bytes());
            ctl[4] = 0xc9;
            let shader = if key.ends_with('3') { Err("damaged".into()) } else { Ok(Shader { key: key.to_string(), stage: Stage::Pixel, ctl, code: vec![0; 64] }) };
            sink(key, shader)?;
        }
        Ok(())
    }
    fn facts(&self, _: &Shader) -> Result<Option<Facts>> {
        Ok(None)
    }
}

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("p3r-library-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn panics_errors_bad_modules_and_missing_shaders_do_not_end_the_build() {
    let dir = folder("bad");
    let mut opts = Options {
        out: dir.join("v"),
        results: dir.join("r"),
        inputs: "000000000000".into(),
        require_all: true,
        excused: BTreeSet::new(),
        dual_want: BTreeSet::new(),
        workers: 2,
        xlate: 1,
        package: "x".into(),
    };
    let tools = Tools { translator: &Broken, compress: None, check: &Unchecked };
    let e = build(&Made, &Pairs::default(), &tools, &opts).unwrap_err();
    assert!(e.0.contains("not in the package"), "{e}");
    opts.require_all = false;
    // nothing builds, so no library, but every shader had its turn and has a result
    let e = build(&Made, &Pairs::default(), &tools, &opts).unwrap_err();
    assert!(e.0.contains("none of"), "{e}");
    assert!(!opts.out.join(LIB_FILE).exists());
    let stamp = Stamp { vk: VK_CHAIN.into(), inputs: opts.inputs.clone(), translator: "broken".into(), raw: true, validator: "none".into() };
    let status: Vec<(String, String)> = (0..3).map(|i| results::read(&opts.results, &format!("{i:016x}"), &stamp).unwrap().0).map(|r| (r.st, r.err)).collect();
    assert_eq!(status[0].0, "translation failed");
    assert!(status[0].1.starts_with("panic: "));
    assert_eq!(status[1], ("translation failed".into(), "no".into()));
    assert_eq!(status[2].0, "reflection failed");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_streamed_library_is_the_reference_writers() {
    let dir = folder("write");
    let stamp = Stamp { vk: VK_CHAIN.into(), inputs: "0273b6283b6f".into(), translator: "t".into(), raw: true, validator: "none".into() };
    let mut records = Vec::new();
    let mut shaders = Vec::new();
    let mut written = Vec::new();
    for i in 0..5u32 {
        let key = format!("{:016x}", u64::from(i) * 977);
        let mut entry = [i as u8; ENTRY_SIZE];
        entry[..8].copy_from_slice(&(u64::from(i) * 977).to_le_bytes());
        let binds = vec![i as u8; (i as usize % 3) * BIND_SIZE];
        let c1 = vec![3; (i as usize % 2) * 11];
        let data: Vec<Vec<u8>> = (0..1 + i % 3).map(|m| vec![(i + m) as u8; 21 + 8 * m as usize]).collect();
        let modules = data.iter().enumerate().map(|(v, d)| StoredModule { variant: v as u32, size: 40, stored: d.len() as u32, codec: 1 }).collect();
        let r = Record { key: key.clone(), stage: "ps".into(), st: OK.into(), entry: entry.to_vec(), binds: binds.clone(), c1: c1.clone(), modules, ..Default::default() };
        written.push((results::write_tmp(&dir, &r, &stamp, &data).unwrap(), key.clone()));
        shaders.push(LibShader {
            key: u64::from(i) * 977,
            entry,
            binds,
            c1,
            modules: data.iter().enumerate().map(|(v, d)| Stored { variant: v as u32, size: 40, codec: 1, data: d.clone() }).collect(),
        });
        records.push(r);
    }
    results::commit(&dir, &written).unwrap();
    let path = dir.join(LIB_FILE);
    write_library(&path, &records.iter().collect::<Vec<_>>(), &dir, &stamp).unwrap();
    let mut want = Vec::new();
    let header = Header { chain: CHAIN, vk_chain: VK_CHAIN, game: GAME, inputs: &stamp.inputs, abi: ABI };
    reference(&mut want, &header, &mut shaders).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), want);
    assert!(stamp::current(&dir, "0273b6283b6f"));
    assert_eq!(crate::live::lib_keys(&path).unwrap().keys.len(), 5);
    std::fs::remove_dir_all(&dir).unwrap();
}
