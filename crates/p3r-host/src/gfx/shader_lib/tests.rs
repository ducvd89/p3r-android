use super::*;

const WORDS: [u32; 6] = [SPIRV_MAGIC, 0x10300, 0, 8, 0, 0x0001_0038];

/// A library of two entries in an 8-byte aligned buffer: one binding and c1 bytes on the first.
struct Lib(Vec<u64>, usize);

impl Lib {
    fn new() -> Lib {
        let module: Vec<u8> = WORDS.iter().flat_map(|w| w.to_le_bytes()).collect();
        let c1 = [7u8; 12];
        let h = Header {
            magic: MAGIC,
            version: VERSION,
            chain: *b"chain\0\0\0\0\0\0\0\0\0\0\0",
            vk_chain: *b"vkchain\0\0\0\0\0\0\0\0\0",
            game: *b"040091C0232EE000",
            inputs: [0; 16],
            entry_count: 2,
            entry_off: 128,
            bind_count: 1,
            bind_off: 256,
            mod_count: 1,
            mod_off: 280,
            blob_off: 296,
            blob_size: (module.len() + c1.len()) as u64,
            subgroup_size: 64,
            ssbo_align: 64,
            abi: *b"abcdefabcdef",
        };
        let e = Entry {
            key: 5,
            vin_types: 0,
            stage: 4,
            mod_count: 1,
            flags: 0,
            module: 0,
            bind: 0,
            bind_count: 1,
            fout_types: 0,
            local: [0; 3],
            fout_mask: 1,
            uint_mask: 0,
            shared: 0,
            c1_off: module.len() as u32,
            c1_len: c1.len() as u32,
            vin_mask: 0,
            c1_off_hi: 0,
            reserved: 0,
        };
        let second = Entry { key: 9, bind_count: 0, c1_len: 0, ..e };
        let b = Bind { kind: 1, desc: 6, binding: 256, set: 0, flags: 0, count: 1, reg: 2, off: 0, skind: 0, dim: 0, sreg: 0, soff: 0, step: 0, bytes: 0 };
        let m = ModuleRec { off: 0, size: module.len() as u32, stored: module.len() as u32, variant: 0, codec: CODEC_RAW, off_hi: 0 };
        let mut bytes = Vec::new();
        bytes.extend_from_slice(bytes_of(&h));
        bytes.extend_from_slice(bytes_of(&e));
        bytes.extend_from_slice(bytes_of(&second));
        bytes.extend_from_slice(bytes_of(&b));
        bytes.extend_from_slice(bytes_of(&m));
        bytes.extend_from_slice(&module);
        bytes.extend_from_slice(&c1);
        let mut l = Lib(vec![0; bytes.len().div_ceil(8)], bytes.len());
        l.bytes_mut().copy_from_slice(&bytes);
        l
    }
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast(), self.1) }
    }
    fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast(), self.1) }
    }
    fn open(&self, want: &Want) -> Result<Shlib, String> {
        unsafe { Shlib::over(self.bytes().as_ptr(), self.1, want) }
    }
    fn patched(&self, at: usize, v: &[u8]) -> Result<Taken, String> {
        let mut l = Lib(self.0.clone(), self.1);
        l.bytes_mut()[at..at + v.len()].copy_from_slice(v);
        check(l.bytes(), &Want::default())
    }
}

#[test]
fn lookups_give_the_entry_its_modules_and_words() {
    let lib = Lib::new();
    let l = lib.open(&Want::default()).unwrap();
    unsafe {
        let e = vka_shlib_find(&l, 5);
        assert!(!e.is_null() && vka_shlib_find(&l, 9) != e);
        assert!(vka_shlib_find(&l, 6).is_null() && vka_shlib_find(&l, 100).is_null());
        let m = vka_shlib_module(&l, e, 0);
        assert!(vka_shlib_module(&l, e, 1).is_null());
        let (mut n, mut err) = (0, [0; 64]);
        let w = vka_shlib_spirv(&l, m, &mut n, err.as_mut_ptr(), err.len());
        assert_eq!((std::slice::from_raw_parts(w, n / 4), n), (&WORDS[..], 24));
        libc::free(w.cast());
    }
}

#[test]
fn the_hash_ignores_positions_and_follows_content() {
    let lib = Lib::new();
    let hash = |lib: &Lib| unsafe {
        let l = lib.open(&Want::default()).unwrap();
        vka_shlib_entry_hash(&l, vka_shlib_find(&l, 5))
    };
    let h = hash(&lib);
    // the value the C gave for this library's entry
    assert_eq!(h, 0x0220_1313_2bb2_e1bc);
    let mut other = Lib(lib.0.clone(), lib.1);
    other.bytes_mut()[8] ^= 1; // the header's chain: not part of an entry
    assert_eq!(hash(&other), h);
    other.bytes_mut()[296 + 20] ^= 1; // a module byte
    assert_ne!(hash(&other), h);
}

#[test]
fn an_older_library_is_taken_by_its_abi_only() {
    let lib = Lib::new();
    let want = Want { chain: Some(b"chain"), vk_chain: Some(b"newer"), game: None, abi: Some(b"abcdefabcdef") };
    assert_eq!(check(lib.bytes(), &want), Ok(Taken { by_abi: 1, differs: 0 }));
    let host = Want { abi: Some(HOST_ABI.as_bytes()), ..want };
    assert_eq!(check(lib.bytes(), &host).unwrap_err(), "Vulkan chain vkchain, this host has newer (library ABI abcdefabcdef, this host's 288a138fa7d1)");
    let mut old = Lib::new();
    old.bytes_mut()[116..128].copy_from_slice(b"674db0a4ff79");
    assert_eq!(check(old.bytes(), &host), Ok(Taken { by_abi: 2, differs: LOG_PAGES }));
    old.bytes_mut()[116..128].fill(0);
    let none = check(old.bytes(), &Want { chain: Some(b"x"), ..Want::default() }).unwrap_err();
    assert_eq!(none, "translator chain chain, this host has x (library ABI none, this host's not asked)");
}

#[test]
fn damaged_tables_are_refused() {
    let lib = Lib::new();
    let max = u32::MAX.to_le_bytes();
    assert_eq!(check(&lib.bytes()[..127], &Want::default()).unwrap_err(), "127 bytes: shorter than the header");
    assert_eq!(lib.patched(0, &[0; 4]).unwrap_err(), "magic 0, not a Vulkan shader library");
    assert_eq!(lib.patched(72, &max).unwrap_err(), "entry table out of the file");
    assert_eq!(lib.patched(96, &[0xff; 8]).unwrap_err(), "blob out of the file");
    assert_eq!(lib.patched(192, &1u64.to_le_bytes()).unwrap_err(), "entry 1 (key 0000000000000001) out of order");
    assert_eq!(lib.patched(128 + 20, &max).unwrap_err(), "entry 0000000000000005: modules past the table");
    // an offset near the top of 64 bits must not wrap round into the blob
    let mut wrap = Lib::new();
    wrap.bytes_mut()[128 + 44..128 + 48].copy_from_slice(&max);
    wrap.bytes_mut()[128 + 56..128 + 60].copy_from_slice(&max);
    assert_eq!(check(wrap.bytes(), &Want::default()).unwrap_err(), "entry 0000000000000005: c1 bytes past the blob");
    for n in 0..lib.1 {
        assert!(check(&lib.bytes()[..n], &Want::default()).is_err(), "cut to {n}");
    }
}
