//! Go to Super (IntelliJ's Ctrl+U): from a class to the type it extends,
//! from an overriding member to the one it overrides. Found from the text:
//! the enclosing declaration's supertypes (Kotlin's `: Base()`, Java's
//! `extends`/`implements`, Rust's `impl Trait for`); the server's
//! definition of the first goes there, and an overriding member is looked
//! for in it.
use super::Location;

/// What Go to Super goes to from `byte` in `text`: where the supertype's
/// name is (to ask its definition), and the member to find in it.
pub fn target(text: &str, byte: usize) -> Option<(usize, Option<String>)> {
    let byte = byte.min(text.len());
    let line_start = text[..byte].rfind('\n').map_or(0, |at| at + 1);
    let line_end = text[byte..].find('\n').map_or(text.len(), |at| byte + at);
    let line = &text[line_start..line_end];
    let member = overriding(line);
    // On a type's own line: its supertypes; else the type around the caret.
    let header_start = if member.is_none() && declares_type(line) {
        line_start
    } else {
        enclosing_block(text, line_start)?
    };
    let header_end = text[header_start..].find('{').map_or(text.len(), |at| header_start + at);
    let header = &text[header_start..header_end];
    let at = supertype(header)?;
    Some((header_start + at, member))
}

/// `override fun name` / `override val name` / Rust's `fn name` in an impl.
fn overriding(line: &str) -> Option<String> {
    let words: Vec<&str> = line.split(|c: char| c.is_whitespace() || c == '(' || c == ':' || c == '<').filter(|w| !w.is_empty()).collect();
    let overrides = words.contains(&"override") || line.contains("@Override");
    let keyword = words
        .iter()
        .position(|w| matches!(*w, "fun" | "val" | "var" | "fn"))?;
    let name = words.get(keyword + 1)?;
    // Rust: a function in an `impl Trait for` overrides the trait's.
    (overrides || words[keyword] == "fn").then(|| name.trim_matches('`').to_owned())
}

fn declares_type(line: &str) -> bool {
    line.split_whitespace()
        .any(|w| matches!(w, "class" | "interface" | "object" | "impl" | "enum" | "record"))
}

/// The start of the line opening the block that `from` (a line start) is
/// in: going up, the first `{` left open.
fn enclosing_block(text: &str, from: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut end = from;
    for (start, line) in lines_before(text, from) {
        let code = line.split("//").next().unwrap_or(line);
        for c in code.chars().rev() {
            match c {
                '}' => depth += 1,
                '{' if depth == 0 => {
                    // The declaration may start lines above its `{`.
                    return Some(header_start(text, start, end));
                }
                '{' => depth -= 1,
                _ => {}
            }
        }
        end = start;
    }
    None
}

/// The lines before `from`, nearest first, each with where it starts.
fn lines_before(text: &str, from: usize) -> impl Iterator<Item = (usize, &str)> {
    let before = &text[..from];
    let mut end = before.len();
    std::iter::from_fn(move || {
        if end == 0 {
            return None;
        }
        let body_end = end.saturating_sub(1);
        let start = before[..body_end].rfind('\n').map_or(0, |at| at + 1);
        let line = &before[start..body_end];
        end = start;
        Some((start, line))
    })
}

/// A declaration whose `{` is on the line starting at `brace_line`: its
/// first line (the one with `class`/`impl`), up to a dozen lines above.
fn header_start(text: &str, brace_line: usize, _next: usize) -> usize {
    let line_at = |start: usize| {
        let end = text[start..].find('\n').map_or(text.len(), |e| start + e);
        &text[start..end]
    };
    let mut start = brace_line;
    for _ in 0..12 {
        if declares_type(line_at(start)) {
            return start;
        }
        if start == 0 {
            break;
        }
        let previous = text[..start - 1].rfind('\n').map_or(0, |at| at + 1);
        let line = line_at(previous);
        if line.trim().is_empty() || line.trim_end().ends_with('}') || line.trim_end().ends_with(';') {
            break;
        }
        start = previous;
    }
    brace_line
}

/// In a type's header (up to its `{`), where its first supertype's name
/// is: after a `:` outside brackets (Kotlin), `extends`/`implements`
/// (Java), or `impl X for` (Rust).
fn supertype(header: &str) -> Option<usize> {
    let name_at = |from: usize| -> Option<usize> {
        let rest = &header[from..];
        let skip = rest.len() - rest.trim_start().len();
        let at = from + skip;
        header[at..]
            .chars()
            .next()
            .filter(|c| c.is_alphabetic() || *c == '_')
            .map(|_| at)
    };
    let rust_impl = header
        .split_whitespace()
        .any(|word| word == "impl" || word.starts_with("impl<"));
    if let Some(impl_at) = header.find("impl").filter(|_| rust_impl) {
        // `impl<T> Trait for Type`: the trait.
        let after = &header[impl_at + 4..];
        let for_at = after.find(" for ")?;
        let mut from = impl_at + 4;
        if after.trim_start().starts_with('<') {
            from += after.find('>')? + 1;
        }
        let _ = for_at;
        return name_at(from);
    }
    for keyword in [" extends ", " implements "] {
        if let Some(at) = header.find(keyword) {
            return name_at(at + keyword.len());
        }
    }
    let mut depth = 0i32;
    for (at, c) in header.char_indices() {
        match c {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' => depth -= 1,
            ':' if depth == 0 => return name_at(at + 1),
            _ => {}
        }
    }
    None
}

/// Where `member` is declared in `text`: its line and column (characters).
pub fn find_member(text: &str, member: &str) -> Option<(u32, u32)> {
    for (number, line) in text.lines().enumerate() {
        for keyword in ["fun ", "val ", "var ", "fn "] {
            let mut from = 0;
            while let Some(found) = line[from..].find(keyword) {
                let at = from + found;
                let rest = line[at + keyword.len()..].trim_start();
                let rest = match rest.strip_prefix('<') {
                    Some(generic) => generic.find('>').map_or(rest, |end| generic[end + 1..].trim_start()),
                    None => rest,
                };
                // `fun Receiver.name` too.
                let name = rest.split(|c: char| c == '(' || c == ':' || c == '<' || c.is_whitespace()).next().unwrap_or("");
                let name = name.rsplit('.').next().unwrap_or(name);
                let before_ok = at == 0 || !line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
                if before_ok && name == member {
                    let column = line[..line.find(member).unwrap_or(at)].chars().count();
                    return Some((number as u32, column as u32));
                }
                from = at + keyword.len();
            }
        }
    }
    None
}

/// The location to land on for `member` in the definition at `location`:
/// its declaration in that file, if found.
pub fn member_location(location: &Location, member: &str) -> Option<(u32, u32)> {
    let text = std::fs::read_to_string(location.uri.path()).ok()?;
    find_member(&text, member)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at<'a>(text: &'a str, found: Option<(usize, Option<String>)>) -> Option<(&'a str, Option<String>)> {
        found.map(|(byte, member)| {
            let end = text[byte..].find(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(text.len(), |e| byte + e);
            (&text[byte..end], member)
        })
    }

    #[test]
    fn kotlin_classes_and_overrides() {
        let text = "class Impl(\n    private val a: Int,\n) : Base(), Other {\n    override fun load(id: Int): Int {\n        return 1\n    }\n}\n";
        let caret = text.find("load").unwrap();
        assert_eq!(at(text, target(text, caret)), Some(("Base", Some("load".into()))));
        let caret = text.find("Impl").unwrap();
        // Its constructor's line is the class's: up to its `{`.
        assert_eq!(at(text, target(text, caret)).map(|(n, _)| n), Some("Base"));
        let java = "public class A extends B implements C {\n    @Override\n    public void run() {}\n}\n";
        assert_eq!(at(java, target(java, java.find("A ").unwrap())).map(|(n, _)| n), Some("B"));
        let rust = "impl<T> Shape for Circle<T> {\n    fn area(&self) -> f32 { 1.0 }\n}\n";
        assert_eq!(at(rust, target(rust, rust.find("area").unwrap())), Some(("Shape", Some("area".into()))));
    }

    #[test]
    fn members_are_found_by_name() {
        let text = "interface Base {\n    fun loadAll(): Int\n    fun load(id: Int): Int\n    val name: String\n}\n";
        assert_eq!(find_member(text, "load"), Some((2, 8)));
        assert_eq!(find_member(text, "name"), Some((3, 8)));
        assert_eq!(find_member(text, "missing"), None);
    }
}
