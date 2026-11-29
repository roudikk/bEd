//! IntelliJ's Ctrl+click on a constructor: where it's called (the class
//! constructed), rather than its declaration. Kotlin's `constructor`
//! keyword, and a class header's parentheses (its primary constructor).

/// The byte of the class name whose constructor is at `byte` in `text`:
/// on a `constructor` keyword, or on the `(` (or `)`) of a class header's
/// primary constructor.
pub(crate) fn class_at(text: &str, byte: usize) -> Option<usize> {
    let byte = byte.min(text.len());
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let word = {
        let start = text[..byte].rfind(|c: char| !is_name(c)).map_or(0, |at| at + 1);
        let end = text[byte..].find(|c: char| !is_name(c)).map_or(text.len(), |at| byte + at);
        &text[start..end]
    };
    let on_paren = text[byte..].starts_with('(');
    if word != "constructor" && !on_paren {
        return None;
    }
    // The declaration this is in: from its line back to `class Name`.
    let line_start = text[..byte].rfind('\n').map_or(0, |at| at + 1);
    let head = &text[line_start..byte];
    if let Some(at) = class_name_in(head) {
        // A primary constructor: on `class Name(…` or
        // `class Name private constructor(…`, before any body.
        let between = &head[at..];
        if !between.contains('{') && !between.contains('=') {
            return Some(line_start + at);
        }
    }
    // A secondary `constructor(…)` in a class's body: the class around it.
    if word == "constructor" {
        let mut depth = 0i32;
        let before = &text[..line_start];
        for (at, c) in before.char_indices().rev() {
            match c {
                '}' => depth += 1,
                '{' if depth > 0 => depth -= 1,
                '{' => {
                    let header_start = before[..at].rfind(['\n', ';', '}']).map_or(0, |n| n + 1);
                    let header = &before[header_start..at];
                    return class_name_in(header).map(|name| header_start + name);
                }
                _ => {}
            }
        }
    }
    None
}

/// Where the name after the last `class` in `text` starts.
fn class_name_in(text: &str) -> Option<usize> {
    let mut found = None;
    let mut from = 0;
    while let Some(at) = text[from..].find("class ") {
        let at = from + at;
        let starts_word = at == 0 || !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
        if starts_word {
            let rest = &text[at + "class ".len()..];
            let skipped = rest.len() - rest.trim_start().len();
            let name = at + "class ".len() + skipped;
            if text[name..].starts_with(|c: char| c.is_alphabetic() || c == '_') {
                found = Some(name);
            }
        }
        from = at + 1;
    }
    found
}

/// Whether a usage's line constructs: the name followed (after spaces and
/// type arguments) by `(`, and not declaring it.
pub(crate) fn constructs(line: &str, name_end_char: usize) -> bool {
    let rest: String = line.chars().skip(name_end_char).collect();
    let mut rest = rest.trim_start();
    if rest.starts_with('<') {
        let mut depth = 0;
        let mut end = None;
        for (at, c) in rest.char_indices() {
            match c {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(at + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        match end {
            Some(end) => rest = rest[end..].trim_start(),
            None => return false,
        }
    }
    let before: String = line.chars().take(name_end_char).collect();
    let declares = ["class ", "interface ", "object ", "fun ", "struct ", "enum "]
        .iter()
        .any(|keyword| before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').ends_with(keyword));
    rest.starts_with('(') && !declares
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_point_at_their_class() {
        let text = "class Cart(val items: List<Item>) {\n    constructor(item: Item) : this(listOf(item))\n}\n";
        let name = text.find("Cart").unwrap();
        // The header's parenthesis.
        assert_eq!(class_at(text, text.find('(').unwrap()), Some(name));
        // A secondary constructor's keyword.
        assert_eq!(class_at(text, text.find("constructor").unwrap() + 3), Some(name));
        let private = "class Token private constructor(val id: String)\n";
        assert_eq!(class_at(private, private.find("constructor").unwrap()), Some(private.find("Token").unwrap()));
        // A call's parenthesis isn't a constructor.
        let call = "fun a() {\n    println(1)\n}\n";
        assert_eq!(class_at(call, call.find('(').unwrap() + 10), None);
    }

    #[test]
    fn constructions_are_calls() {
        assert!(constructs("val cart = Cart(items)", 15));
        assert!(constructs("val box = Box<Int>(1)", 13));
        assert!(!constructs("fun total(cart: Cart): Int", 20));
        assert!(!constructs("class Cart(val items: List<Item>)", 10));
    }
}
