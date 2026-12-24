//! The formats on made-up text: what the corpus round trips cannot show (errors), and what must work without the corpus.

use p3r_shader::dump::{AstKind, Body, Dump, Node};
use p3r_shader::job::{Job, Resources};

const EMITTED: &str = "p3r-dump b 1\nfeat 0 0\nfunc 0 - 0 0 0\nop o0 MarkLabel None 0 0 0 0 0 [B0] []\n\
comment o1 \"0x000000: \\\"made up\\\"\"\nop o2 Add.FP32 None 1 0 0 0 0 [L0] [c3:10,#3f800000]\nop o3 Copy None 0 0 0 0 0 [r4] [L0]\n\
local L0 o2 [o3,x0]\ncbuf 0 Std140 0 0 \"example\" [403:data:16]\nphys 0\n";

const STRUCTURED: &str = "p3r-dump d 1\nfeat 0 0\nhelpers 0\nio Output FragmentOutputColor 0 0\nphys 0\nfunc 0 fun0 1 [] []\n\
local L0 2\nn 0 0 s block Main\nn 1 1 s asg\nn 2 2 d var L0 2\nn 3 2 s op CompareEqual None 0 0 2\nn 4 3 s var #1 5\n\
n 5 3 s var #2 5\nn 6 1 s block If\nn 7 2 c var L0 2\nn 8 2 s op Discard None 0 0 0\ndu L0 [1] [6,x0]\n";

#[test]
fn made_up_dumps() {
    let Dump::Emitted(ir) = Dump::parse(EMITTED).unwrap() else {
        panic!("not B")
    };
    let Body::Linear(nodes) = &ir.functions[0].body else {
        panic!("B is linear")
    };
    assert!(matches!(&nodes[1], Node::Comment { text, .. } if text == "0x000000: \"made up\""));
    assert_eq!(Dump::Emitted(ir).write(), EMITTED);

    let Dump::Structured(s) = Dump::parse(STRUCTURED).unwrap() else {
        panic!("not D")
    };
    let main = &s.functions[0].main;
    assert_eq!(main.children.len(), 2);
    assert_eq!(main.children[0].children[1].children.len(), 2);
    assert_eq!(main.children[1].kind, AstKind::Block("If".to_string()));
    assert_eq!(Dump::Structured(s).write(), STRUCTURED);
}

#[test]
fn damaged_dumps_are_refused() {
    for bad in [
        "p3r-dump e 1\n",
        "p3r-dump b 1\nfeat 0 0\nfunc 0 - 0 0 0\nop o0 MarkLabel None\n",
        &EMITTED.replace("phys 0\n", ""),
        &STRUCTURED.replace("CompareEqual None 0 0 2", "CompareEqual None 0 0 3"),
        &STRUCTURED.replace("n 4 3", "n 4 5"),
    ] {
        assert!(Dump::parse(bad).is_err(), "accepted: {bad}");
    }
}

#[test]
fn files_refuse_unknown_fields() {
    let job = "[{\"key\":\"k\",\"stage\":\"cs\",\"code\":\"code.bin\",\"tex\":{\"0\":\"2d\"},\"img\":{\"1\":{\"type\":\"3d\",\"fmt\":\"R32Uint\"}},\
\"attr\":{},\"fout\":{},\"c1\":\"00ff\",\"arch\":\"sm86\",\"nvn2_cs\":[1,2,3,4,5,6,7],\"debug\":true,\"reduced\":true,\"local\":[8,8,1],\"shared\":0}]\n";
    let jobs = Job::parse_file(job).unwrap();
    assert_eq!(jobs[0].c1, [0, 255]);
    assert_eq!(Job::write_file(&jobs), job);
    assert!(Job::parse_file(&job.replace("\"shared\"", "\"surprise\"")).is_err());
    assert!(Resources::parse("{}").is_err());
    assert!(Job::parse_file(&"[".repeat(100_000)).is_err());
}
