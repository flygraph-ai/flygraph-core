use std::io::Write;
use std::process::{Command, Stdio};

const SOURCES: [&str; 3] = [
    include_str!("flygraph-core.lean"),
    include_str!("flygraph-core-lemmas.lean"),
    include_str!("flygraph-core-trace.lean"),
];
const STANDARD_AXIOMS: [&str; 3] = ["propext", "Classical.choice", "Quot.sound"];
const KEYWORDS: [&str; 3] = ["theorem", "def", "abbrev"];

fn words(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !(c.is_alphanumeric() || c == '_'))
}

fn declared(line: &str) -> Option<(&str, &str)> {
    let line = line.strip_prefix("private ").unwrap_or(line);
    let (keyword, rest) = line.split_once(' ')?;
    let keyword = KEYWORDS.iter().find(|known| **known == keyword)?;
    let name = rest
        .trim_start()
        .split(|c: char| c.is_whitespace() || "(:{[".contains(c))
        .next()?;
    Some((keyword, name))
}

fn run_lean(source: String) -> Vec<String> {
    let mut lean = Command::new("lean")
        .arg("--stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("lean must be on PATH");
    let mut stdin = lean.stdin.take().expect("lean stdin");
    let writer = std::thread::spawn(move || stdin.write_all(source.as_bytes()));
    let output = lean.wait_with_output().expect("lean ran");
    writer
        .join()
        .expect("writer thread")
        .expect("lean read the source");
    let text = String::from_utf8(output.stdout).expect("lean printed UTF-8");
    assert!(output.status.success(), "lean failed:\n{text}");
    text.lines().map(String::from).collect()
}

fn axioms_of(report: &str) -> Vec<&str> {
    match report.split_once("depends on axioms: [") {
        Some((_, list)) => list.trim_end_matches(']').split(", ").collect(),
        None => {
            assert!(
                report.ends_with("does not depend on any axioms"),
                "unexpected report: {report}"
            );
            Vec::new()
        }
    }
}

#[test]
fn lean_files_use_only_standard_axioms() {
    let lines = || SOURCES.iter().flat_map(|source| source.lines());
    assert!(
        !lines().flat_map(words).any(|word| word == "axiom"),
        "a Lean file declares an axiom"
    );
    let declarations: Vec<(&str, &str)> = lines().filter_map(declared).collect();
    for keyword in KEYWORDS {
        let written = lines()
            .flat_map(words)
            .filter(|word| *word == keyword)
            .count();
        let found = declarations.iter().filter(|(k, _)| *k == keyword).count();
        assert!(found > 0, "no {keyword} found");
        assert_eq!(found, written, "a {keyword} was not recognised");
    }
    let mut source = SOURCES.join("\n");
    source.push_str("\nnamespace GraphStoreSpec\n");
    for (_, name) in &declarations {
        source.push_str(&format!("#print axioms {name}\n"));
    }
    source.push_str("end GraphStoreSpec\n");
    let reports = run_lean(source);
    assert_eq!(reports.len(), declarations.len(), "{reports:#?}");
    for report in &reports {
        for axiom in axioms_of(report) {
            assert!(STANDARD_AXIOMS.contains(&axiom), "{report}");
        }
    }
}
