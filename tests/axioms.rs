use std::io::Write;
use std::process::{Command, Stdio};

const SOURCES: [&str; 2] = [
    include_str!("flygraph-core.lean"),
    include_str!("flygraph-core-trace.lean"),
];
const STANDARD_AXIOMS: [&str; 3] = ["propext", "Classical.choice", "Quot.sound"];
const KEYWORDS: [&str; 9] = [
    "theorem", "def", "abbrev", "lemma", "instance", "opaque", "example", "partial", "unsafe",
];
const FORBIDDEN: [&str; 5] = ["axiom", "sorry", "admit", "implemented_by", "extern"];
const MODIFIERS: [&str; 8] = [
    "private",
    "protected",
    "noncomputable",
    "partial",
    "unsafe",
    "scoped",
    "local",
    "public",
];

fn words(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !(c.is_alphanumeric() || c == '_'))
}

fn strip_attrs(line: &str) -> &str {
    let mut rest = line.trim_start();
    while rest.starts_with("@[") {
        if let Some(end) = rest.find(']') {
            rest = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    rest
}

fn strip_modifiers(line: &str) -> &str {
    let mut rest = strip_attrs(line);
    loop {
        let Some((word, tail)) = rest.split_once(' ') else {
            return rest;
        };
        if MODIFIERS.contains(&word) {
            rest = tail.trim_start();
        } else {
            return rest;
        }
    }
}

fn declared(line: &str) -> Option<(&str, &str)> {
    let line = strip_modifiers(line);
    let (keyword, rest) = line.split_once(' ').unwrap_or((line, ""));
    let keyword = KEYWORDS.iter().find(|known| **known == keyword)?;
    if *keyword == "example" {
        return Some((keyword, ""));
    }
    let name = rest
        .trim_start()
        .split(|c: char| c.is_whitespace() || "(:{[".contains(c))
        .next()
        .unwrap_or("");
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

fn pinned_lean_version() -> &'static str {
    include_str!("../lean-toolchain")
        .trim()
        .rsplit_once('v')
        .expect("lean-toolchain pins a version")
        .1
}

fn lean_reports_pinned_version() {
    let output = Command::new("lean")
        .arg("--version")
        .output()
        .expect("lean must be on PATH");
    assert!(output.status.success(), "lean --version failed");
    let text = String::from_utf8(output.stdout).expect("lean --version printed UTF-8");
    let pinned = pinned_lean_version();
    assert!(
        text.contains(&format!("version {pinned}")),
        "lean --version {text:?} does not match lean-toolchain {pinned}"
    );
}

fn source_lines() -> impl Iterator<Item = &'static str> {
    SOURCES.iter().copied().flat_map(str::lines)
}

fn assert_forbidden_tokens() {
    for token in FORBIDDEN {
        assert!(
            !source_lines().flat_map(words).any(|word| word == token),
            "a Lean file uses {token}"
        );
    }
    assert!(
        !source_lines().any(|line| line.contains("@[extern")),
        "a Lean file uses @[extern]"
    );
}

fn assert_declarations_recognised(declarations: &[(&str, &str)]) {
    for keyword in KEYWORDS {
        let written = source_lines()
            .flat_map(words)
            .filter(|word| *word == keyword)
            .count();
        let found = declarations.iter().filter(|(k, _)| *k == keyword).count();
        if matches!(keyword, "lemma" | "instance" | "opaque" | "example") {
            assert_eq!(found, written, "a {keyword} was not recognised");
            continue;
        }
        if matches!(keyword, "partial" | "unsafe") {
            let as_modifier = source_lines()
                .filter(|line| {
                    let trimmed = strip_attrs(line);
                    trimmed.starts_with(&format!("{keyword} "))
                        || trimmed.starts_with(&format!("private {keyword} "))
                })
                .count();
            assert_eq!(
                as_modifier, written,
                "a {keyword} was not recognised as a declaration modifier"
            );
            continue;
        }
        assert!(found > 0, "no {keyword} found");
        assert_eq!(found, written, "a {keyword} was not recognised");
    }
}

fn assert_standard_axioms(declarations: &[(&str, &str)]) {
    let mut source = SOURCES.join("\n");
    source.push_str("\nnamespace GraphStoreSpec\n");
    let named: Vec<&str> = declarations
        .iter()
        .map(|(_, name)| *name)
        .filter(|name| !name.is_empty())
        .collect();
    for name in &named {
        source.push_str(&format!("#print axioms {name}\n"));
    }
    source.push_str("end GraphStoreSpec\n");
    let reports = run_lean(source);
    assert_eq!(reports.len(), named.len(), "{reports:#?}");
    for report in &reports {
        for axiom in axioms_of(report) {
            assert!(STANDARD_AXIOMS.contains(&axiom), "{report}");
        }
    }
}

#[test]
fn lean_files_use_only_standard_axioms() {
    lean_reports_pinned_version();
    assert_forbidden_tokens();
    let declarations: Vec<(&str, &str)> = source_lines().filter_map(declared).collect();
    assert_declarations_recognised(&declarations);
    assert_standard_axioms(&declarations);
}
