const GUIDE: &str = include_str!("../docs/guide.md");
const STORE: &str = include_str!("../src/store.rs");
const ITEMS: [&str; 4] = ["pub fn ", "pub struct ", "pub enum ", "pub use uuid::"];

fn public_names() -> Vec<&'static str> {
    STORE
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            ITEMS.iter().find_map(|item| line.strip_prefix(item))
        })
        .filter_map(|rest| {
            rest.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .next()
        })
        .collect()
}

fn examples() -> String {
    GUIDE
        .split("```")
        .skip(1)
        .step_by(2)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn guide_examples_use_every_public_item() {
    let names = public_names();
    assert!(names.contains(&"open") && names.contains(&"GraphStore") && names.contains(&"Uuid"));
    let code = examples();
    let words: Vec<&str> = code
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .collect();
    for name in names {
        assert!(
            words.contains(&name),
            "docs/guide.md has no example of {name}"
        );
    }
}
