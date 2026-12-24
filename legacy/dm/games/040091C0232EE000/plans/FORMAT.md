# Rewrite plan, version 1

A plan turns one module of one build into the rewriter's output files without any analysis. The emitter needs the
player's own NSO and the plan: no disassembler, no jump-table resolver, no spin search. `tools/apply_plan.py` is a
working emitter in Python; where this text and that file differ, the file is right (it is what the byte proof runs).

A plan holds offsets, kinds, register numbers, counts, the rewriter's own words and, to refuse other modules, the
build ID and SHA-256 sums. It holds no instruction or data of the game: every game word is read from the module.

## 1. Encoding

- Little-endian. `u8`, `u32`, `i32` are fixed width.
- `uv`: unsigned LEB128 (7 bits a byte, low first, bit 7 = more follows).
- `sv`: signed, zigzag then `uv`: `v >= 0 -> 2v`, `v < 0 -> -2v - 1`.
- Distances between code addresses are stored in words (bytes / 4).

## 2. Header

| field | type | meaning |
|---|---|---|
| magic | 8 bytes | `P3RPLAN\x01` (the last byte is the version) |
| module | u8 | 0 `main`, 1 `subsdk0`, 2 `sdk`; the name is the output files' stem |
| build_id | 32 bytes | NSO header offset 0x40 |
| 3 segments | each u32 memory offset, u32 size, 32 bytes SHA-256 | text, ro, data, of the decompressed bytes |
| bss | u32 | NSO header offset 0x3C |
| far | u8 | 1: the patch area lies before the module base (`main`) |
| PATCH_OFF | i32 | image offset of the patch area (negative when far) |
| KEY_PAGE_OFF | u32 | image offset of the key page |
| IMAGE_SIZE | u32 | far only, else 0 |
| FILE_IMAGE_LEN | u32 | far only, else 0 |

**Refuse the module** unless: magic `NSO0`; build ID and bss equal; each segment's memory offset and size (NSO header
`0x10 + 16*i`: u32 file offset, u32 memory offset, u32 size) equal; after decompression (flags at 0x0C, bit i = segment
i is one LZ4 block of stored size u32 at `0x60 + 4*i`) each segment's SHA-256 equals. Also refuse a plan with another
version, one cut short, or with bytes left over.

`orig` = the image: a buffer of `data.offset + data.size` bytes, zero, with the three segments at their offsets.
`TEXT_END` = text size, `RO_OFF`, `DATA_OFF` = memory offsets of ro and data.

## 3. Body: five sections, in this order

Each section is `uv count` followed by that many entries. **The order of operations is the order of the plan**: the
patch area is filled by appending, so each stub's address follows from all stubs before it.

`img` starts as a copy of `orig`. Sections 3.1 and the branch writes of 3.3 to 3.5 change `img`.

### 3.1 Edits (applied first, no stubs)

`uv` distance in words from the previous edit (first: from 0), `uv` n, n*4 bytes of new words, `uv` reason, and for
reason 1 three more `uv`: constructor offset, vtable offset, name-getter slot.

Before writing the new words, keep the old bytes (read from `img`) for `cuts.tsv`. New words are the rewriter's:
`1f2003d5` (nop) in main, `087ca052` and `097ca052` (mov w8 / w9, #0x3e00000) in sdk.

### 3.2 Fixups rows (constants)

`uv` key, then: key 1 `UE_MALLOC_VT` + `uv` value; key 2 `UE_MALLOC_SLOT` + `uv` value; key 3 `UE_CVAR:<name>` +
`uv` name number + `uv` value. Names by number:

```
 0 t.MaxFPS                       13 r.DepthOfFieldQuality
 1 rhi.SyncInterval               14 r.MotionBlurQuality
 2 nvn.SyncInterval               15 r.AmbientOcclusionLevels
 3 r.Streaming.PoolSize           16 r.SSS.Quality
 4 Project.FrameRateLimit         17 r.LightFunctionQuality
 5 r.Shadow.MaxResolution         18 r.EyeAdaptationQuality
 6 r.Shadow.MaxCSMResolution      19 r.ViewDistanceScale
 7 r.Shadow.CSM.MaxCascades       20 r.StaticMeshLODDistanceScale
 8 r.Shadow.DistanceScale         21 r.DynamicRes.OperationMode
 9 r.Streaming.MipBias            22 r.DynamicRes.MinScreenPercentage
10 r.MipMapLODBias                23 r.DynamicRes.MaxScreenPercentage
11 r.MaxAnisotropy                24 r.TemporalAA.Upsampling
12 r.SSR.Quality                  25 r.Upscale.Quality
```

### 3.3 Sites (ascending address)

`uv` distance in words from the previous site (first: from 0), then `u8` op:

| op | kind | further bytes | name in `sites.tsv` |
|---|---|---|---|
| `0x80 \| 0x10? \| mask` | x18 plain | if bit 4 is clear: u8 `S<<4 \| T`; if set: S=0, T=1 | x18 |
| 1 | x18 conditional branch | u8 `S<<4 \| T` | x18 |
| 2 | x18 adr / adrp | none (S=0, T=1) | x18 |
| 3 | br x18, landing pads | sv (base - site) in words, uv count | x18 |
| 4 | br x18, offset table | sv (table - site), sv (anchor - site), both in words; uv count | x18 |
| 5 | mrs xN, tpidr_el0 | none | tpidr_r |
| 6 | mrs xN, tpidrro_el0 | none | tpidrro_r |
| 7 | msr tpidr_el0, xN | none | tpidr_w |
| 8 | svc | none | svc |
| 9 | mrs xN, cntpct_el0 | none | cntpct |
| 10 | mrs xN, ctr_el0 | none | ctr |

`mask` bits 0..3 = the register fields at bit positions 0, 5, 10, 16 that hold x18 and get S.

For every site except ctr: emit the stub (section 5), then write `B(site, stub start)` at the site in `img`.
For ctr: no stub; write `0xD2A00080 | (w & 31)` (movz xN, #4, lsl #16) at the site.

Table jump targets: `target[i] = anchor + (i32 at table + 4*i)`, i < count, read from `orig`. `anchor == table` for
the plain form; in `main` it is the address the `adr x18` before the branch gives.

### 3.4 Observation gates (after all sites, in plan order)

`uv` offset in words (absolute), `uv` gate number, `uv` reason. `w` = the word at the offset in `img` (after the
edits: in `main` it is the nop). Emit the gate stub, write `B(offset, stub start)`.

### 3.5 Spin waits (last, ascending head)

`uv` distance in words from the previous head (first: from 0), `uv` n, then n `uv` distances in words from the
previous node (the first from the head, so it is 0). Nodes are the loop's words, ascending, not always adjacent.
**All words of spin waits are read from `orig`** (an earlier region's back-edge patch must not be seen).

## 4. Words and branches

```
B(from,to)      0x14000000 | ((to-from)>>2 & 0x3FFFFFF)          reach ±128 MiB
BEQ(from,to)    0x54000000 | (((to-from)>>2 & 0x7FFFF)<<5)
STP(t,t2,off)   0xA9000000 | ((off/8 & 0x7F)<<15) | t2<<10 | 31<<5 | t        [sp,#off]
LDP(t,t2,off)   0xA9400000 | same fields
PUSH            stp x29,x30,[sp,#-16]!   0xA9800000 | (0x7E<<15) | 30<<10 | 31<<5 | 29 = 0xA9BF7BFD
POP             ldp x29,x30,[sp],#16     0xA8C00000 | (2<<15)    | 30<<10 | 31<<5 | 29 = 0xA8C17BFD
STUR(t,n,off)   0xF8000000 | (off & 0x1FF)<<12 | n<<5 | t
LDUR(t,n,off)   0xF8400000 | (off & 0x1FF)<<12 | n<<5 | t
LDR(t,n,i)      0xF9400000 | i<<10 | n<<5 | t                 ldr xt,[xn,#8*i]
STR(t,n)        0xF9000000 | n<<5 | t                         str xt,[xn]
ADRP(d,pc,tgt)  imm = ((tgt & ~0xFFF) - (pc & ~0xFFF)) >> 12  (signed, 21 bits)
                0x90000000 | (imm & 3)<<29 | (imm>>2 & 0x7FFFF)<<5 | d
ADDI(d,n,i,sh)  0x91000000 | sh<<22 | i<<10 | n<<5 | d
SUBI(d,n,i,sh)  0xD1000000 | sh<<22 | i<<10 | n<<5 | d
ADD(d,n,m)      0x8B000000 | m<<16 | n<<5 | d
CMP(n,m)        0xEB00001F | m<<16 | n<<5
BR(n)           0xD61F0000 | n<<5
BLR(n)          0xD63F0000 | n<<5
BRK18           0xD4200300
NOP             0xD503201F
MRS_TP(r)       0xD53BD040 | r                                mrs xr, tpidr_el0
```

Reading a game word `w` at address `a`:

- `b`: `w >> 26 == 5`, imm26 at bit 0. `b.cond`: top byte 0x54; `cbz/cbnz`: `w & 0x7E000000 == 0x34000000`; both
  imm19 at bit 5. `tbz/tbnz`: `w & 0x7E000000 == 0x36000000`, imm14 at bit 5. Target = `a + 4 * signed(imm)`.
  A "branch" below means any of these (never bl).
- `rebranch(w, pc, tgt)`: for `b` it is `B(pc, tgt)`; else replace the imm19 / imm14 field with `(tgt-pc)>>2`,
  keeping all other bits; fail if out of reach.
- `adr/adrp`: imm = signed 21 bits of `(w>>5 & 0x7FFFF)<<2 | (w>>29 & 3)`; bit 31 set = adrp:
  `(a & ~0xFFF) + imm*4096`; else adr: `a + imm`. Register `w & 31`.
- `sp_writeback(w)`: 0 unless `(w>>5 & 31) == 31`. One register pre/post-indexed (`w & 0x3B200400 == 0x38000400`):
  signed imm9 at bit 12. Pair pre/post-indexed (`w & 0x3A800000 == 0x28800000`): signed imm7 at bit 15, times
  `4 << (w>>30)` if bit 26 (SIMD), else 8 if `w>>30 == 2`, else 4. Else 0. (Only two sites in sdk have one.)

## 5. Stubs

`here` = `PATCH_OFF + len(patch)` (image address of the next word). `a` = the site, `w` its word in `img`.
`B(x)` below means `B(here, x)`. Thread slots: K18=0, KTLS=1, KTLR=2, KGATE=3 (words of the key page).

```
TP(r)          = MRS_TP(r); LDR(r,r,2)                        ; r = the thread's slot block
SLOT(r,tmp,k)  = ADRP(tmp,here,KEY_PAGE_OFF); LDR(tmp,tmp,k); ADD(r,r,tmp)
BORROW(S,T,sv) = STP(S,T,sv); TP(T); SLOT(T,S,K18); LDR(S,T,0)    ; S = guest x18, T = its slot
GATE(kind,arg,off):
    PUSH; TP(30); SLOT(30,29,KGATE); LDR(30,30,0); LDR(29,31,0); BLR(30)
    record gate (here, kind, arg, off)                        ; here = address of the POP
    POP
```

**x18 plain** (S, T, mask): `d = sp_writeback(w)` (must be 0 or >= -96); `save = -112 if d != 0 else -16`.
`BORROW(S,T,save)`; `w` with every field in mask replaced by S (each such field must hold 18); `STR(S,T)`;
`LDP(S,T,save-d)`; `B(a+4)`.

**x18 conditional branch** (S, T): `w & 31` is 18. `BORROW(S,T,-16)`;
`(w & M) | 3<<5 | S` with M = `0xFFF80000` for tbz/tbnz, `0xFF000000` for cbz/cbnz (taken = three words on);
`LDP(S,T,-16)`; `B(a+4)`; `LDP(S,T,-16)`; `B(target of w)`.

**x18 adr/adrp**: `STP(0,1,-16)`; `TP(1)`; `SLOT(1,0,K18)` (no load of the old value); `ADRP(0,here,target)`;
for adr also `ADDI(0,0,target & 0xFFF,0)`; `STR(0,1)`; `LDP(0,1,-16)`; `B(a+4)`.

**br x18, both forms, start**: `STUR(16,31,-16)`; `STUR(17,31,-24)`; `TP(16)`; `SLOT(16,17,K18)`; `LDR(16,16,0)`.

**br x18, landing pads** (base, count), continued: `LDUR(17,31,-24)`; `pads = stub start + 96`; `d = pads - base`,
`op` = ADDI if d >= 0 else SUBI, `d = |d|`, `hi = d>>12`, `lo = d & 0xFFF`; while hi: `h = min(hi,0xFFF)`,
`op(16,16,h,1)`, `hi -= h`; if lo: `op(16,16,lo,0)`; `BR(16)`; NOP until `here == pads`;
for i < count: `B(pads + 4*count + 8*i)`; for i < count: `LDUR(16,31,-16)`; `B(base + 4*i)`.

**br x18, offset table** (table, anchor, count), continued: `u` = the targets without duplicates, ascending.
`pads = here + 4*(4*len(u) + 1)`; for k, t in u: `ADRP(17,here,t)`; `ADDI(17,17,t & 0xFFF,0)`; `CMP(16,17)`;
`BEQ(here, pads + 12*k)`. Then `BRK18`; for t in u: `LDUR(16,31,-16)`; `LDUR(17,31,-24)`; `B(t)`.

**mrs tpidr_el0 / tpidrro_el0**: `n = w & 31` (never 18); `tmp = 17 if n == 16 else 16`. `STUR(tmp,31,-16)`;
`TP(n)`; `SLOT(n,tmp,KTLS or KTLR)`; `LDR(n,n,0)`; `LDUR(tmp,31,-16)`; `B(a+4)`.

**msr tpidr_el0**: `n = w & 31` (never 18); `T = 1 if n == 0 else 0`; `tmp` = first of 16, 17 not in {n, T}.
`STUR(T,31,-16)`; `STUR(tmp,31,-24)`; `TP(T)`; `SLOT(T,tmp,KTLS)`; `STR(n,T)`; `LDUR(tmp,31,-24)`;
`LDUR(T,31,-16)`; `B(a+4)`.

**svc**: `GATE('svc', w>>5 & 0xFFFF, a)`; `B(a+4)`.
**cntpct**: `GATE('cntpct', w & 31, a)`; `B(a+4)`.
**Observation gate** (offset, number): `GATE('obs', number, offset)`; `w`; `B(offset+4)`.

**Spin wait** (head, nodes), words from `orig`:

1. In node order: `copy[a] = here`. If the word is a branch, emit 0 and remember (patch index, a). Else emit it.
   Then, unless the word is `b`, and unless the next node is `a+4`: emit 0 and remember a fall-through to `a+4`.
2. `pause = here`; `GATE('spin', 0, head)`; `B(copy[head])`.
3. Fill the remembered words **in the order remembered** (this order fixes where the exit branches land).
   `pc` = the word's own address. Fall-through: `B(pc, copy[a+4] if a+4 is a node else a+4)`.
   Branch with target t: destination = `pause` if t == head; else `copy[t]` if t is a node; else, for `b`, `t`;
   else `exit(t)`. Write `rebranch(w, pc, destination)`.
   `exit(t)`: the first time for t, append `B(t)` to the patch area; return its address (one per t and region).
4. Back-edges = nodes whose word is a branch to head, ascending. For each: if `b`, write `B(a, copy[head])` in
   `img`; else `st = here`, emit `rebranch(w, here, copy[head])`, `B(a+4)`, and write `B(a, st)` in `img`.

## 6. Output files

`<m>` = module name. Text is UTF-8, `\n` line ends, fields split by one tab. `{x}` = lower-case hex with `0x`, no
padding, **negative numbers as `-0x...`** (main's patch addresses). `BUILD` = the first 16 bytes of build_id in hex.

| file | content |
|---|---|
| `<m>.patched.bin` | `img`, zeros up to `FILE_IMAGE_LEN` (far) or `PATCH_OFF` (else), then the patch area |
| `<m>.fixups.tsv` | `# NAME\t{x}` for PATCH_OFF, KEY_PAGE_OFF, KEY_PAGE_SIZE (0x4000), TEXT_END, RO_OFF, DATA_OFF, and if far IMAGE_SIZE, FILE_IMAGE_LEN; then `# KEY_K18_IDX\t0`, `# KEY_KTLS_IDX\t1`, `# KEY_KTLR_IDX\t2`, `# KEY_KGATE_IDX\t3`, `# TARGET_ANDROID\t1`; then section 3.2's rows `# KEY\t{x}`; then `# BUILD_ID\tBUILD` |
| `<m>.gates.tsv` | per gate in emission order: `{x ret}\tkind\t<arg decimal>\t{x off}` |
| `<m>.sites.tsv` | per site `{x}\tname` (table of 3.3, ctr included); then per pad jump `{x}\tJ\t{x base}\t<count>`; then per table jump `{x}\tT\t` + all targets in table order (duplicates kept), joined by spaces; then per spin wait `{x head}\tS\t` + back-edges joined by spaces |
| `<m>.cuts.tsv` | `# BUILD_ID\tBUILD`; per edit `{x}\t<old bytes hex>\t<new bytes hex>\t<reason text>` |
| `<m>.obs.tsv` | `# BUILD_ID\tBUILD`; per observation gate `{x}\t<number decimal>\t<w as 8 hex>\t<reason text>` |
| `<m>.changed.tsv` | `# BUILD_ID\tBUILD`; runs `{x offset}\t{x length}` of the text words that are in a spin region's nodes or differ between `img` and `orig`, ascending, adjacent words merged |
| `<m>.orig.bin` | `orig`'s bytes of those runs, concatenated |

A file with no rows still has its header line; `gates.tsv` and `sites.tsv` have none.

Not made from the plan: `<m>.android.key` and `build_src.sha256` (they hash the Python sources; the app side has to
define its own key, for example from the plan's SHA-256) and `rewrite_<m>.log`.

Edit reason texts (`{off}` = the edit's offset):

1. `FMallocBinned3 (Unreal Engine 4.26 / 4.27): its constructor at {ctor}, called at {off}; its vtable {vt}, the name getter slot <slot decimal>: the constructor call at {off} → nop, gate OBS_UE_MALLOC on it (ue_malloc.py)`
2. `AddressRegionManager constructor: node area limit mov w8,#0x3fe00000 → mov w8,#0x3e00000 [function match]`
3. `AddressRegionManager constructor: length of the node area registered as an occupied region mov w9,#0x3fe00000 → mov w9,#0x3e00000 [function match]`

Gate reason texts:

1. `FMallocBinned3 constructor call (cut): the object in x0; the host puts its allocator's vtable in (hle_uemalloc.c)`
2. `VammManager::AllocateAddressRegion entry: the size in x2`
3. `VammManager::AllocateAddressRegion: the new region's address in x<number>>8>, stored through the out pointer`
4. `VammManager::FreeAddressRegion entry: the address in x1`
5. `StandardAllocator::Initialize(void *, size_t) entry: the size in x2, capped when the address in x1 is null`
6. `StandardAllocator::Initialize(void *, size_t, bool) entry: the size in x2, capped when the address in x1 is null`

## 7. What occurs in this game

| operation | main | subsdk0 | sdk |
|---|---|---|---|
| edit (cut) | 1 | 0 | 2 |
| fixups rows | 26 | 0 | 0 |
| x18 plain (of them with sp write-back) | 65089 | 6853 | 15120 (2) |
| x18 conditional branch | 813 | 80 | 213 |
| x18 adr / adrp | 196 | 24 | 66 |
| br x18, landing pads | 7 | 2 | 12 |
| br x18, offset table | 1 | 0 | 0 |
| mrs tpidr_el0 | 189 | 0 | 2 |
| mrs tpidrro_el0 | 0 | 0 | 428 |
| msr tpidr_el0 | 0 | 0 | 3 |
| svc | 0 | 0 | 72 |
| cntpct | 0 | 0 | 40 |
| ctr_el0 | 0 | 0 | 5 |
| observation gates | 1 | 0 | 5 |
| spin wait regions (nodes) | 82 (796) | 7 (55) | 5 (52) |

Not in this game, so not in the format (`plan_gen.py` stops if one appears): exclusive windows and retry blocks,
spin loops with exclusive adds, lock sequences, test loops or adr/adrp; blr x18; br x18 tail calls; x18 with sp as
destination; sub sp, sp, xN; mrs / msr of x18; cntvct; lock acquires to ldaxr; Unity, UE3 and Trinity patches;
frame-step stubs; two patch areas; cross-module branches; the Apple target; other fixups keys.

## 8. Sizes

`main.plan` 150,913 bytes, `sdk.plan` 35,842, `subsdk0.plan` 15,789 (203 KB together, about 80 KB deflated).
