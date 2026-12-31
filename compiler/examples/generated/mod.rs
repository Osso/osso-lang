//! A generated project of about 50,000 lines. It is always the same, so runs compare.

use osso::program::Source;

pub const MODULES: usize = 135;
const GROUPS: usize = 10;

/// Each module uses the one before it, so the import graph is one long chain.
fn module(index: usize) -> String {
    let mut text = String::new();
    if index > 0 {
        text += &format!("use bench::m{};\n\n", index - 1);
    }
    for group in 0..GROUPS {
        let previous = match index {
            0 => "value".to_string(),
            _ => format!("m{}::step{group}(value)", index - 1),
        };
        text += &format!(
            "pub struct Item{group} {{
    pub id: int,
    pub name: str,
    pub tags: List<str>,
}}

pub enum Error{group} {{
    Missing(str),
    Range {{ low: int, high: int }},
}}

pub fn step{group}(value: int) -> int {{
    if value > 1000 {{ value.div(2) }} else {{ value + {group} }}
}}

pub fn find{group}(items: List<Item{group}>, name: str) -> Item{group} ! Error{group} {{
    for item in items {{
        if item.name == name && item.id > {previous_id} {{
            return Ok(item);
        }}
    }}
    return Err(Error{group}::Missing(name));
}}

pub fn describe{group}(items: List<Item{group}>) -> str {{
    let names = items.filter(i => i.id > 2).map(i => \"{{i.name}}-{{i.id}}\");
    match find{group}(items, \"first\") {{
        Ok(item) => \"found {{item.name}} in {{names.len()}}\",
        Err(Error{group}::Missing(name)) => \"no {{name}}\",
        Err(Error{group}::Range {{ low, high }}) => \"{{low}} to {{high}}\",
    }}
}}

pub fn next{group}(value: int) -> int {{
    {previous}
}}

",
            previous_id = group
        );
    }
    text
}

pub fn sources() -> Vec<Source> {
    let source = |index| Source {
        name: format!("bench::m{index}"),
        file: format!("m{index}.osl").into(),
        text: module(index),
    };
    let last = MODULES - 1;
    let main = Source {
        name: "bench".into(),
        file: "main.osl".into(),
        text: format!("use bench::m{last};\nfn main() {{ print(m{last}::next0(1)); }}\n"),
    };
    (0..MODULES).map(source).chain([main]).collect()
}
