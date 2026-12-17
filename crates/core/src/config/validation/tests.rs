use super::json_value;
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag};
use serde_json::Value;

const README: &str = include_str!("../../../../../docs/specs/ag-toml/README.md");
const SCHEMA: &str = include_str!("../../../../../docs/specs/ag-toml/format-1.schema.json");

#[test]
fn documented_toml_examples_match_the_format_one_schema() {
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let mut events = Parser::new(README);
    let mut count = 0;
    while let Some(event) = events.next() {
        if let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(language))) = event
            && language.as_ref() == "toml"
        {
            let mut source = String::new();
            for event in events.by_ref() {
                match event {
                    Event::Text(text) => source.push_str(&text),
                    Event::End(_) => break,
                    _ => {}
                }
            }
            let example: toml::Table = toml::from_str(&source).unwrap();
            let instance = json_value(toml::Value::Table(example));
            validator.validate(&instance).unwrap();
            count += 1;
        }
    }
    assert!(count > 0, "the format specification needs a TOML example");
}
