//! Which pixel shaders are drawn with which vertex shader (`shader_pairs.tsv`, `pso_pairs.tsv`), the keys
//! a build of a selection needs, and their order: a vertex shader gets an output for every location its
//! pixel shaders read and it does not write, so those are translated first.

use super::Stage;
use crate::input::{Error, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

#[derive(Default)]
pub struct Pairs(BTreeMap<String, BTreeSet<String>>);

impl Pairs {
    /// Adds the `vertex <TAB> pixel` rows of a table.
    pub fn add(&mut self, text: &str) -> Result<()> {
        for line in text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
            let cells: Vec<&str> = line.split_whitespace().collect();
            let [vs, ps] = cells[..] else {
                return Err(Error(format!("a pair row that is not two keys: {line}")));
            };
            self.0.entry(vs.to_string()).or_default().insert(ps.to_string());
        }
        Ok(())
    }

    /// The profile's two tables; the second need not be there.
    pub fn load(folder: &Path) -> Result<Pairs> {
        let mut pairs = Pairs::default();
        for (name, needed) in [("shader_pairs.tsv", true), ("pso_pairs.tsv", false)] {
            let file = folder.join(name);
            match std::fs::read_to_string(&file) {
                Ok(text) => pairs.add(&text)?,
                Err(e) if !needed && e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error(format!("cannot read {}: {e}", file.display()))),
            }
        }
        Ok(pairs)
    }

    /// The pixel shaders paired with a vertex shader.
    pub fn of<'a>(&'a self, vs: &str) -> impl Iterator<Item = &'a str> + 'a {
        self.0.get(vs).into_iter().flatten().map(String::as_str)
    }

    /// `want` with the pixel shaders paired with them that are among `located`, sorted; every located key
    /// when nothing is wanted.
    pub fn build_keys<'a>(&'a self, want: &BTreeSet<&'a str>, located: &BTreeSet<&'a str>) -> Vec<&'a str> {
        if want.is_empty() {
            return located.iter().copied().collect();
        }
        let paired = want.iter().flat_map(|vs| self.of(vs)).filter(|ps| located.contains(ps));
        want.iter().copied().chain(paired).collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// The locations a vertex shader's pixel shaders read, given what each translated one reads. Its
    /// padding is what of these its own module does not write.
    pub fn read_by_pixels(&self, vs: &str, inputs: &HashMap<String, BTreeSet<u32>>) -> BTreeSet<u32> {
        self.of(vs).filter_map(|ps| inputs.get(ps)).flatten().copied().collect()
    }
}

/// The build's order: everything but vertex shaders first, then the vertex shaders.
pub fn order<T>(items: &mut [T], stage: impl Fn(&T) -> Stage) {
    // stable: each group keeps its order
    items.sort_by_key(|i| stage(i) == Stage::Vertex);
}

/// The keys of the profile's selected set (`shader_seen.tsv`) that the map has, sorted.
pub fn selection<'a>(seen: &str, map: &BTreeSet<&'a str>) -> Vec<&'a str> {
    let listed = seen.lines().filter_map(|l| l.get(..16)).filter(|k| k.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    listed.filter_map(|k| map.get(k).copied()).collect::<BTreeSet<_>>().into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_order_and_padding() {
        let mut p = Pairs::default();
        p.add("# c\nv\tp\nv\tq\nw\tmissing\n").unwrap();
        assert!(p.add("one\n").is_err());
        let located = BTreeSet::from(["p", "q", "v", "w", "x"]);
        assert_eq!(p.build_keys(&BTreeSet::from(["w", "v"]), &located), ["p", "q", "v", "w"]);
        assert_eq!(p.build_keys(&BTreeSet::new(), &located).len(), 5);
        let inputs = HashMap::from([("p".to_string(), BTreeSet::from([1, 2])), ("q".to_string(), BTreeSet::from([2, 5]))]);
        assert_eq!(p.read_by_pixels("v", &inputs), BTreeSet::from([1, 2, 5]));
        assert!(p.read_by_pixels("x", &inputs).is_empty());
        let mut items = [Stage::Vertex, Stage::Pixel, Stage::Vertex, Stage::Compute];
        order(&mut items, |s| *s);
        assert_eq!(items, [Stage::Pixel, Stage::Compute, Stage::Vertex, Stage::Vertex]);
        let map = BTreeSet::from(["0000000000000001", "0000000000000002"]);
        let seen = "# 0000000000000002\n0000000000000001\tvertex\n00000000000000ff\tpixel\nshort\n";
        assert_eq!(selection(seen, &map), ["0000000000000001"]);
    }
}
