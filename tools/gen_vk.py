#!/usr/bin/env python3
"""The Vulkan bindings the replay's Rust uses, from the headers its C compiles against.

    $PY -I tools/gen_vk.py            writes the generated files
    $PY -I tools/gen_vk.py --check    fails when the files in the tree are not what it would write

Emitted: every Vk* type, VK_* constant and vk* function named in legacy/dm/gfx/{vk_android,nvn} or in the
crate's Rust, with what those need, and the `vk` function table of vka.h.
  crates/p3r-host/src/gfx/vk.rs        types, constants, function pointer types
  crates/p3r-host/src/gfx/vk/layout.rs the structs' size and offset asserts
  crates/p3r-host/src/gfx/vka/fns.rs   the table and one function per entry, so a call reads as in C
  native/vk_abi_check.h                the same sizes, offsets and values as C asserts (in abi_check.c,
                                       so every ./build.sh compiles them with the NDK clang for arm64)
"""
import os, pathlib, re, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
LEGACY = ROOT / "legacy/dm"
NDK = pathlib.Path(os.environ.get("NDK") or pathlib.Path.home() / "Library/Android/sdk/ndk/28.2.13676358")
HEADERS = [LEGACY / "third_party/vulkan-headers/include/vulkan/vulkan_core.h",
           # not vendored: the replay's C takes it from the NDK too
           next(NDK.glob("toolchains/llvm/prebuilt/*/sysroot/usr/include/vulkan/vulkan_android.h"))]
VK_RS = ROOT / "crates/p3r-host/src/gfx/vk.rs"
LAYOUT_RS = ROOT / "crates/p3r-host/src/gfx/vk/layout.rs"
FNS_RS = ROOT / "crates/p3r-host/src/gfx/vka/fns.rs"
CHECK_H = ROOT / "native/vk_abi_check.h"
VKA_H = LEGACY / "gfx/vk_android/vka.h"

PRIM = {"uint8_t": ("u8", 1), "uint16_t": ("u16", 2), "uint32_t": ("u32", 4), "uint64_t": ("u64", 8), "int8_t": ("i8", 1),
        "int16_t": ("i16", 2), "int32_t": ("i32", 4), "int64_t": ("i64", 8), "size_t": ("usize", 8), "float": ("f32", 4),
        "double": ("f64", 8), "char": ("c_char", 1), "int": ("c_int", 4), "void": ("c_void", 0)}
OPAQUE = ["AHardwareBuffer", "ANativeWindow"]

# ---------- the headers ----------
text = "\n".join(re.sub(r"//[^\n]*|/\*.*?\*/", "", h.read_text(), flags=re.S) for h in HEADERS)
handles = {m[2]: m[1] is None for m in re.finditer(r"VK_DEFINE_(NON_DISPATCHABLE_)?HANDLE\((\w+)\)", text)}
handles.pop("object", None)
aliases = {m[2]: m[1] for m in re.finditer(r"^typedef (\w+) (\w+);", text, re.M)}
structs = {m[2]: (m[1], m[3]) for m in re.finditer(r"typedef (struct|union) (\w+) \{(.*?)\} \2;", text, re.S)}
enums, values = {}, {}          # enum type -> members; constant -> (type or None, C expression)
for m in re.finditer(r"typedef enum (\w+) \{(.*?)\} \1;", text, re.S):
    enums[m[1]] = []
    for name, expr in re.findall(r"(\w+)\s*=\s*([^,\n]+)", m[2]):
        values[name] = (m[1], expr.strip()); enums[m[1]].append(name)
for t, name, expr in re.findall(r"^static const (\w+) (VK_\w+) = ([^;]+);", text, re.M):
    values[name] = (t, expr.strip())
defines = {m[1]: m[2].strip() for m in re.finditer(r"^#define (VK_[A-Z0-9_]+|VK_\w+_(?:SPEC_VERSION|EXTENSION_NAME)) +([^\\\n]+)$", text, re.M)}
pfns = {m[2]: (m[1].strip(), m[3]) for m in re.finditer(r"typedef ([\w \*]+?) ?\(VKAPI_PTR \*(PFN_\w+)\)\((.*?)\);", text, re.S)}

# ---------- what the replay names ----------
def sources():
    for d in (LEGACY / "gfx/vk_android", LEGACY / "gfx/nvn", ROOT / "crates/p3r-host/src"):
        for p in sorted(d.rglob("*")):
            if p.suffix in (".c", ".h", ".inc", ".rs", ".S") and p not in (VK_RS, LAYOUT_RS, FNS_RS):
                yield p.read_text(errors="replace")

named = set()
for s in sources():
    named.update(re.findall(r"\b(?:PFN_)?[Vv][Kk][A-Za-z0-9_]*", s))

# the table of vka.h
def macro_list(name):
    m = re.search(r"#define %s\(X\)((?:.*\\\n)*.*)\n" % name, VKA_H.read_text())
    return re.findall(r"X\((vk\w+)\)", re.sub(r"/\*.*?\*/", "", m[1]))

groups = {"global": macro_list("VKA_GLOBAL_FNS"), "instance": macro_list("VKA_INSTANCE_FNS"), "device": macro_list("VKA_DEVICE_FNS")}
table = ["vkGetInstanceProcAddr"] + groups["global"] + groups["instance"] + groups["device"]
named.update(table)

# ---------- types ----------
def member(decl):
    """`const char* const* name[3][4]` -> (base C type, [constness per star, outer first], name, [array lengths])"""
    decl = " ".join(decl.split())
    assert ":" not in decl, "bit field: " + decl
    dims = [int(d) if d.isdigit() else number(d) for d in re.findall(r"\[(\w+)\]", decl)]
    decl = re.sub(r"\[\w+\]", "", decl).strip()
    decl, name = re.match(r"(.*?)\s*(\b\w+)$", decl).groups()
    toks = re.findall(r"\*|\w+", decl.replace("struct ", ""))
    base, const, stars = None, False, []
    for t in toks:
        if t == "const": const = True
        elif t == "*": stars.insert(0, const); const = False
        else: base = t
    return base, stars, name, dims

def number(name):
    return int(defines[name].strip("()U"))

types, order = set(), []
def need(t):
    """Marks type t and what it is made of; `order` lists them dependencies first."""
    if t in types or t in PRIM or t in OPAQUE:
        return
    types.add(t)
    if t in structs:
        for d in structs[t][1].split(";"):
            if d.strip():
                need(member(d)[0])
    elif t in pfns:
        ret, args = pfns[t]
        need(member(ret + " x")[0])
        for a in args.split(","):
            if a.strip() != "void":
                need(member(a)[0])
    elif t in aliases:
        need(aliases[t])
    else:
        assert t in handles or t in enums, "unknown type " + t
    order.append(t)

known = set(structs) | set(handles) | set(enums) | set(aliases) | set(pfns)
for n in sorted(named):
    if n in known:
        need(n)
    elif n.startswith("vk") and "PFN_" + n in pfns:
        need("PFN_" + n)

def layout(t, stars=(), dims=()):
    """(size, align) on arm64."""
    if stars: size = align = 8
    elif t in PRIM: size = align = PRIM[t][1]
    elif t in handles or t in pfns: size = align = 8
    elif t in enums: size = align = 4
    elif t in aliases: size, align = layout(aliases[t])
    else: size, align, _ = struct_layout(t)
    for d in dims:
        size *= d
    return size, align

def struct_layout(t):
    kind, body = structs[t]
    off, size, align, fields = 0, 0, 1, []
    for d in body.split(";"):
        if not d.strip():
            continue
        base, stars, name, dims = member(d)
        s, a = layout(base, stars, dims)
        off = 0 if kind == "union" else (size + a - 1) // a * a
        fields.append((name, base, stars, dims, off))
        size, align = max(size, off + s), max(align, a)
    return (size + align - 1) // align * align, align, fields

# ---------- constants ----------
def stype_of(s):
    want = s[2:].lower()
    hits = [n for n in enums["VkStructureType"] if n[len("VK_STRUCTURE_TYPE_"):].replace("_", "").lower() == want]
    assert len(hits) == 1, "no sType constant for " + s
    return hits[0]

stypes = {s: stype_of(s) for s in order if s in structs and "sType" in re.findall(r"\b(\w+);", structs[s][1])}
wanted = {n for n in named if n in values or n in defines} | set(stypes.values())

def evaluate(expr):
    e = expr.strip()
    while e.startswith("(") and e.endswith(")"):
        e = e[1:-1].strip()
    if e.startswith('"'): return "str", e[1:-1]
    m = re.fullmatch(r"~(\d+)(U|ULL)", e)
    if m: return ("u32", 0xFFFFFFFF ^ int(m[1])) if m[2] == "U" else ("u64", 0xFFFFFFFFFFFFFFFF ^ int(m[1]))
    if re.fullmatch(r"[\d.]+[Ff]", e): return "f32", float(e[:-1])
    m = re.fullmatch(r"-?(0x[0-9A-Fa-f]+|\d+)(U|UL|ULL)?", e)
    if m: return ("u64" if m[2] in ("ULL", "UL") else "u32"), int(e.rstrip("UL"), 0)
    m = re.fullmatch(r"VK_MAKE_API_VERSION\((\d+), (\d+), (\d+), (\w+)\)", e)
    if m:
        v, major, minor, patch = m.groups()
        patch = int(patch) if patch.isdigit() else int(defines.get(patch, "0").split()[0])
        return "u32", int(v) << 29 | int(major) << 22 | int(minor) << 12 | patch
    if e in values: return evaluate(values[e][1])
    if e in defines: return evaluate(defines[e])
    return None

consts = []                     # (name, Rust type, C type or None, value)
for n in sorted(wanted, key=lambda n: (values.get(n, ("",))[0] or "", n)):
    if n in values:
        t, expr = values[n]
        need(t)
        _, v = evaluate(expr)
        consts.append((n, t, t, v))
    else:
        r = evaluate(defines[n])
        if r is None:           # include guards, attributes, function-like helpers
            continue
        consts.append((n, "u64" if n == "VK_WHOLE_SIZE" else r[0], None, r[1]))

# ---------- Rust ----------
KEYWORDS = {"type", "ref", "in", "box", "move"}
def ident(n):
    return "r#" + n if n in KEYWORDS else n

def rust_type(base, stars=(), dims=()):
    t = PRIM[base][0] if base in PRIM else base
    for const in reversed(stars):
        t = ("*const " if const else "*mut ") + t
    for d in reversed(dims):
        t = "[%s; %d]" % (t, d)
    if base in pfns and not stars:
        t = "Option<%s>" % t
    return t

def signature(pfn):
    ret, args = pfns[pfn]
    out = []
    for a in args.split(","):
        if a.strip() == "void":
            continue
        base, stars, name, dims = member(a)
        if dims:                # an array parameter is a pointer
            stars, dims = [a.strip().startswith("const")] + stars, []
        out.append((ident(name), rust_type(base, stars)))
    base, stars, _, _ = member(ret + " x")
    return out, "" if base == "void" and not stars else " -> " + rust_type(base, stars)

GENERATED = "// Generated by tools/gen_vk.py from the Vulkan headers the replay's C compiles against (%d). Do not edit.\n"
version = int(re.search(r"#define VK_HEADER_VERSION (\d+)", text)[1])
rs = [GENERATED % version, """//! Vulkan's types as the replay uses them. Handles are newtypes; enums and flags are plain integers,
//! because a driver may hand back values this header does not know. A struct with an `sType` gets it
//! from `Default`, so `VkImageCreateInfo { format, ..Default::default() }` is complete.
#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals, clippy::all)]

use std::ffi::{CStr, c_char, c_int, c_void};
"""]
for o in OPAQUE:
    rs.append("#[repr(C)]\npub struct %s {\n    _opaque: [u8; 0],\n}\n" % o)
for name, int_type, dispatchable in (("dispatchable", "usize", True), ("object", "u64", False)):
    names = sorted(t for t in order if t in handles and handles[t] == dispatchable)
    rs.append("""macro_rules! %s_handle {
    ($($n:ident)*) => {$(
        #[repr(transparent)]
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
        pub struct $n(pub %s);
        impl $n {
            pub const NULL: Self = Self(0);
            pub fn is_null(self) -> bool {
                self.0 == 0
            }
        }
    )*};
}
%s_handle!(
    %s
);
""" % (name, int_type, name, "\n    ".join(names)))

for t in order:
    if t in enums:
        rs.append("pub type %s = i32;\n" % t if "FlagBits" not in t else "pub type %s = u32;\n" % t)
    elif t in aliases:
        rs.append("pub type %s = %s;\n" % (t, rust_type(aliases[t])))
rs.append("\n")
for t in order:
    if t in pfns:
        args, ret = signature(t)
        rs.append('pub type %s = unsafe extern "C" fn(%s)%s;\n' % (t, ", ".join("%s: %s" % a for a in args), ret))
rs.append("\n")
checks = []
for t in order:
    if t not in structs:
        continue
    size, align, fields = struct_layout(t)
    kind = structs[t][0]
    rs.append("#[repr(C)]\n#[derive(Clone, Copy)]\npub %s %s {\n" % (kind, t))
    rs.extend("    pub %s: %s,\n" % (ident(n), rust_type(b, s, d)) for n, b, s, d, _ in fields)
    rs.append("}\n")
    rs.append("impl Default for %s {\n    fn default() -> Self {\n" % t)
    zero = "// SAFETY: integers, floats, raw pointers and Option<fn> are all valid as zero bytes.\n        unsafe { std::mem::zeroed::<Self>() }"
    if t in stypes:
        rs.append("        %s\n" % zero.replace("unsafe {", "let mut s: Self = unsafe {").replace(">() }", ">() };"))
        rs.append("        s.sType = %s;\n        s\n" % stypes[t])
    else:
        rs.append("        %s\n" % zero)
    rs.append("    }\n}\n")
    checks.append((t, size, fields))
rs.append("\n")
for n, t, _, v in consts:
    if t == "str": rs.append('pub const %s: &CStr = c"%s";\n' % (n, v))
    elif t == "f32": rs.append("pub const %s: f32 = %r;\n" % (n, v))
    else: rs.append("pub const %s: %s = %d;\n" % (n, t, v))
rs.append("\nmod layout;\n")
layouts = [GENERATED % version, """//! The layouts of vk.rs's structs, the same numbers native/vk_abi_check.h asserts on the C side.

use super::*;
use std::mem::{offset_of, size_of};

const _: () = {
"""]
for t, size, fields in checks:
    layouts.append("    assert!(size_of::<%s>() == %d);\n" % (t, size))
    layouts.extend("    assert!(offset_of!(%s, %s) == %d);\n" % (t, ident(n), off) for n, _, _, _, off in fields)
layouts.append("};\n")

# the table
fns = [GENERATED % version, """//! The `vk` table of vka.h ([`crate::gfx::device::start`] owns it): every entry point, loaded through
//! vkGetInstanceProcAddr / vkGetDeviceProcAddr; a missing optional one is `None`. One function per
//! entry under its C name, so a call reads as in C. The device's hooks, the encoder and
//! `gbar::install` replace entries while the device is being made, before any thread records.
#![allow(non_snake_case, clippy::all)]

use crate::gfx::vk::*;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{offset_of, size_of, transmute};
use std::ptr::addr_of;

#[repr(C)]
pub struct Fns {
"""]
fns.extend("    pub %s: Option<PFN_%s>,\n" % (f, f) for f in table)
fns.append("""}

pub use crate::gfx::device::start::vk;

#[cold]
fn missing(name: &str) -> ! {
    crate::die!("vk: {name} called, but the driver did not give it")
}

""")
for f in table:
    args, ret = signature("PFN_" + f)
    fns.append("""/// # Safety
/// The Vulkan rules of `%s`.
#[inline]
pub unsafe fn %s(%s)%s {
    match unsafe { (*addr_of!(vk)).%s } {
        Some(f) => unsafe { f(%s) },
        None => missing("%s"),
    }
}
""" % (f, f, ", ".join("%s: %s" % a for a in args), ret, f, ", ".join(a for a, _ in args), f))
for g, names in groups.items():
    fns.append("""
/// Looks up the %s entry points of `t`, in vka.h's order; one that `get` does not know is `None`.
///
/// # Safety
/// `get` answers each name with the function of that name, or `None`.
pub unsafe fn load_%s(t: &mut Fns, mut get: impl FnMut(&CStr) -> Option<PFN_vkVoidFunction>) {
    // SAFETY: a function pointer of the named entry, read back as that entry's own type.
    unsafe {
""" % (g, g))
    fns.extend('        t.%s = transmute::<Option<PFN_vkVoidFunction>, Option<PFN_%s>>(get(c"%s"));\n' % (f, f, f) for f in names)
    fns.append("    }\n}\n")
fns.append("\nconst _: () = {\n    assert!(size_of::<Fns>() == %d);\n" % (8 * len(table)))
fns.extend("    assert!(offset_of!(Fns, %s) == %d);\n" % (f, 8 * i) for i, f in enumerate(table))
fns.append("};\n")

c = [GENERATED % version, "// The layouts and values crates/p3r-host/src/gfx/{vk.rs,vka/fns.rs} assert. Included by abi_check.c, after vka.h.\n"]
c.append('_Static_assert(sizeof(vka_fns) == %d, "vka_fns");\n' % (8 * len(table)))
c.extend('_Static_assert(offsetof(vka_fns, %s) == %d, "vka_fns.%s");\n' % (f, 8 * i, f) for i, f in enumerate(table))
for t, size, fields in checks:
    c.append('_Static_assert(sizeof(%s) == %d, "%s");\n' % (t, size, t))
    c.extend('_Static_assert(offsetof(%s, %s) == %d, "%s.%s");\n' % (t, n, off, t, n) for n, _, _, _, off in fields)
for n, t, ct, v in consts:
    if t == "str": c.append('_Static_assert(__builtin_strcmp(%s, "%s") == 0, "%s");\n' % (n, v, n))
    elif t == "f32": c.append('_Static_assert(%s == %rf, "%s");\n' % (n, v, n))
    else: c.append('_Static_assert((uint64_t)(%s) == (uint64_t)%dll, "%s");\n' % (n, v if v < 1 << 63 else v - (1 << 64), n))

out = {VK_RS: "".join(rs), LAYOUT_RS: "".join(layouts), FNS_RS: "".join(fns), CHECK_H: "".join(c)}
if "--check" in sys.argv:
    stale = [str(p.relative_to(ROOT)) for p, s in out.items() if not p.exists() or p.read_text() != s]
    sys.exit("stale, run tools/gen_vk.py: " + ", ".join(stale) if stale else 0)
for p, s in out.items():
    p.parent.mkdir(exist_ok=True)
    p.write_text(s)
print("%d structs, %d handles, %d constants, %d function types, %d table entries"
      % (len(checks), sum(t in handles for t in order), len(consts), sum(t in pfns for t in order), len(table)))
