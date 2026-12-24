//! Builder call scripts run through both the original C# library and this one: the words must be equal.
//! `data/*.txt` with the C#'s output `data/*.spv`; `P3R_SPV_SCRIPTS` may name a folder with more such pairs.

use std::path::Path;

use p3r_shader::spv::*;

struct Args<'a> {
    tokens: std::str::SplitAsciiWhitespace<'a>,
    results: Vec<Id>,
}

impl<'a> Args<'a> {
    fn tok(&mut self) -> &'a str {
        self.tokens.next().expect("missing argument")
    }
    fn push(&mut self, h: Id) {
        self.results.push(h);
    }
    fn handle(&self, t: &str) -> Id {
        self.results[t
            .strip_prefix('%')
            .expect("handle")
            .parse::<usize>()
            .unwrap()]
    }
    fn id(&mut self) -> Id {
        let t = self.tok();
        self.handle(t)
    }
    fn ids<const N: usize>(&mut self) -> [Id; N] {
        std::array::from_fn(|_| self.id())
    }
    fn num(&mut self) -> u32 {
        self.tok().parse().unwrap()
    }
    fn flag(&mut self) -> bool {
        self.num() != 0
    }
    fn items(&mut self) -> Vec<&'a str> {
        self.tok()
            .trim_matches(['[', ']'])
            .split(',')
            .filter(|s| !s.is_empty())
            .collect()
    }
    fn list(&mut self) -> Vec<Id> {
        self.items().iter().map(|t| self.handle(t)).collect()
    }
    fn nums(&mut self) -> Vec<u32> {
        self.items().iter().map(|t| t.parse().unwrap()).collect()
    }
    fn text(&mut self) -> String {
        let hex = &self.tok()[2..];
        let bytes = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        String::from_utf8(bytes).unwrap()
    }
    fn literal(&mut self) -> Literal {
        let (kind, v) = self.tok().split_once(':').unwrap();
        match kind {
            "u" => Literal::U32(v.parse().unwrap()),
            "i" => Literal::I32(v.parse().unwrap()),
            "l" => Literal::I64(v.parse().unwrap()),
            "q" => Literal::U64(v.parse().unwrap()),
            "f" => Literal::F32(f32::from_bits(v.parse().unwrap())),
            _ => Literal::F64(f64::from_bits(v.parse().unwrap())),
        }
    }
}

mod generated;

fn run(script: &str) -> Vec<u32> {
    let mut m = Module::new(VERSION_1_3);
    let mut a = Args {
        tokens: "".split_ascii_whitespace(),
        results: Vec::new(),
    };
    for line in script.lines() {
        a.tokens = line.split_ascii_whitespace();
        let Some(c) = a.tokens.next().filter(|&c| c != "#") else {
            continue;
        };
        macro_rules! push {
            ($e:expr) => {{
                let h = $e;
                a.push(h);
            }};
        }
        match c {
            "TypeVoid" => push!(m.type_void()),
            "TypeBool" => push!(m.type_bool()),
            "TypeInt" => push!(m.type_int(a.num(), a.flag())),
            "TypeFloat" => push!(m.type_float(a.num())),
            "TypeVector" => push!(m.type_vector(a.id(), a.num())),
            "TypeImage" => push!(m.type_image(
                a.id(),
                Dim(a.num()),
                a.flag(),
                a.flag(),
                a.flag(),
                a.num(),
                ImageFormat(a.num())
            )),
            "TypeSampler" => push!(m.type_sampler()),
            "TypeSampledImage" => push!(m.type_sampled_image(a.id())),
            "TypeArray" => {
                let (e, l) = (a.id(), a.id());
                push!(if a.flag() {
                    m.type_array_unique(e, l)
                } else {
                    m.type_array(e, l)
                })
            }
            "TypeRuntimeArray" => push!(m.type_runtime_array(a.id())),
            "TypeStruct" => {
                let unique = a.flag();
                push!(m.type_struct(unique, &a.list()))
            }
            "TypePointer" => push!(m.type_pointer(StorageClass(a.num()), a.id())),
            "TypeFunction" => {
                let r = a.id();
                push!(m.type_function(r, &a.list()))
            }
            "Constant" => push!(m.constant(a.id(), a.literal())),
            "ConstantTrue" => push!(m.constant_true(a.id())),
            "ConstantFalse" => push!(m.constant_false(a.id())),
            "ConstantNull" => push!(m.constant_null(a.id())),
            "ConstantComposite" => {
                let t = a.id();
                push!(m.constant_composite(t, &a.list()))
            }
            "Variable" => {
                let (t, s) = (a.id(), StorageClass(a.num()));
                let init = a.tok();
                push!(m.variable(t, s, (init != "-").then(|| a.handle(init))))
            }
            "AddGlobalVariable" => m.add_global_variable(a.id()),
            "AddLocalVariable" => m.add_local_variable(a.id()),
            "Label" => push!(m.label()),
            "AddLabel" => m.add_label(a.id()),
            "Function" => push!(m.function(a.id(), FunctionControl(a.num()), a.id())),
            "AddFunction" => m.add_function(a.id()),
            "FunctionParameter" => push!(m.function_parameter(a.id())),
            "FunctionCall" => {
                let [t, f] = a.ids();
                push!(m.function_call(t, f, &a.list()))
            }
            "AccessChain" => {
                let [t, b] = a.ids();
                push!(m.access_chain(t, b, &a.list()))
            }
            "ArrayLength" => push!(m.array_length(a.id(), a.id(), a.num())),
            "Load" => push!(m.load(a.id(), a.id())),
            "Store" => m.store(a.id(), a.id()),
            "LoadAligned" => push!(m.load_aligned(a.id(), a.id(), a.num())),
            "StoreAligned" => m.store_aligned(a.id(), a.id(), a.num()),
            "CompositeConstruct" => {
                let t = a.id();
                push!(m.composite_construct(t, &a.list()))
            }
            "CompositeExtract" => {
                let [t, v] = a.ids();
                push!(m.composite_extract(t, v, &a.nums()))
            }
            "VectorShuffle" => {
                let [t, x, y] = a.ids();
                push!(m.vector_shuffle(t, x, y, &a.nums()))
            }
            "Phi" => {
                let t = a.id();
                push!(m.phi(t, &a.list()))
            }
            "ImageWrite" => {
                let [i, c, t] = a.ids();
                let mask = ImageOperands(a.num());
                m.image_write(i, c, t, mask, &a.list())
            }
            "LoopMerge" => m.loop_merge(a.id(), a.id(), LoopControl(a.num())),
            "SelectionMerge" => m.selection_merge(a.id(), SelectionControl(a.num())),
            "Name" => m.name(a.id(), &a.text()),
            "MemberName" => m.member_name(a.id(), a.num(), &a.text()),
            "Decorate" => m.decorate(a.id(), Decoration(a.num()), &a.nums()),
            "MemberDecorate" => m.member_decorate(a.id(), a.num(), Decoration(a.num()), &a.nums()),
            "AddCapability" => m.add_capability(Capability(a.num())),
            "AddExtension" => m.add_extension(&a.text()),
            "ExtInstImport" => push!(m.ext_inst_import(&a.text())),
            "AddEntryPoint" => {
                let (model, f, name) = (ExecutionModel(a.num()), a.id(), a.text());
                m.add_entry_point(model, f, &name, &a.list())
            }
            "AddExecutionMode" => m.add_execution_mode(a.id(), ExecutionMode(a.num()), &a.nums()),
            "SetMemoryModel" => m.set_memory_model(AddressingModel(a.num()), MemoryModel(a.num())),
            other => assert!(
                generated::generated(&mut m, other, &mut a),
                "unknown call {other}"
            ),
        }
    }
    m.finish()
}

fn check_folder(dir: &Path) -> usize {
    let mut done = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "txt") {
            continue;
        }
        let expected = std::fs::read(path.with_extension("spv")).unwrap();
        let got: Vec<u8> = run(&std::fs::read_to_string(&path).unwrap())
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        let first = got.iter().zip(&expected).position(|(a, b)| a != b);
        assert!(
            got == expected,
            "{}: differs at byte {first:?} ({} and {} bytes)",
            path.display(),
            got.len(),
            expected.len()
        );
        done += 1;
    }
    done
}

#[test]
fn scripts_match_the_original() {
    assert!(check_folder(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data")) > 0);
    if let Ok(more) = std::env::var("P3R_SPV_SCRIPTS") {
        println!("{} more scripts equal", check_folder(Path::new(&more)));
    }
}
