//! What can be implemented, as IntelliJ's gutter marks it ("Is implemented
//! by"): Kotlin's and Java's interfaces, abstract, sealed and open classes
//! and their abstract or open members, Rust's traits and their functions.
//! Found from the text, line by line, so the marks are there as a file
//! opens; a click asks the language server where they're implemented.

/// Something that can be implemented: its line (from 0), and its name's
/// byte offset in that line and the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Implementable {
    pub line: usize,
    pub column: usize,
    pub name: String,
    /// A type (interface, trait, class) rather than a member of one.
    pub is_type: bool,
}

/// The implementables of `text`, a `language` file.
pub fn find(language: &str, text: &str) -> Vec<Implementable> {
    match language {
        "kotlin" | "java" => jvm(text),
        "rust" => rust(text),
        _ => Vec::new(),
    }
}

/// The name after `keyword ` in `code` (letters, digits, `_`), and where.
fn name_after(code: &str, keyword: &str) -> Option<(usize, String)> {
    let mut search = 0;
    while let Some(found) = code[search..].find(keyword) {
        let at = search + found;
        let before = code[..at].chars().next_back();
        if before.is_none_or(|c| !(c.is_alphanumeric() || c == '_')) {
            let rest = &code[at + keyword.len()..];
            let skipped = rest.len() - rest.trim_start().len();
            let rest = rest.trim_start();
            // Kotlin's extension receivers and generics: `fun <T> Foo.bar`.
            let rest_start = at + keyword.len() + skipped;
            let (rest, rest_start) = match rest.strip_prefix('<') {
                Some(after) => {
                    let close = after.find('>').map_or(0, |c| c + 2);
                    let trimmed = rest[close..].trim_start();
                    (trimmed, rest_start + rest.len() - trimmed.len())
                }
                None => (rest, rest_start),
            };
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(rest.len());
            let full = &rest[..end];
            // `Foo.bar`: the name is the last part.
            let name_at = full.rfind('.').map_or(0, |dot| dot + 1);
            let name = &full[name_at..];
            if !name.is_empty() {
                return Some((rest_start + name_at, name.to_owned()));
            }
        }
        search = at + keyword.len();
    }
    None
}

fn has_word(code: &str, word: &str) -> bool {
    code.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == word)
}

fn jvm(text: &str) -> Vec<Implementable> {
    let mut found = Vec::new();
    // Open types' bodies: the depth their `{` opened at, and whether their
    // members are abstract by default (an interface's).
    let mut bodies: Vec<(usize, bool)> = Vec::new();
    let mut depth = 0usize;
    let mut in_block_comment = false;
    for (index, line) in text.lines().enumerate() {
        let mut code = line;
        if in_block_comment {
            match code.find("*/") {
                Some(end) => {
                    in_block_comment = false;
                    code = &code[end + 2..];
                }
                None => continue,
            }
        }
        let offset = line.len() - code.len();
        let code_end = code.find("//").unwrap_or(code.len());
        let code = &code[..code_end];
        let words = |word| has_word(code, word);
        let interface = words("interface") && !code.trim_start().starts_with('@');
        let class = words("class") && !words("enum") && !words("annotation") && !words("data");
        let open_type = interface || class && (words("abstract") || words("sealed") || words("open"));
        if open_type {
            let keyword = if interface { "interface " } else { "class " };
            if let Some((column, name)) = name_after(code, keyword) {
                found.push(Implementable {
                    line: index,
                    column: offset + column,
                    name,
                    is_type: true,
                });
                if code.contains('{') {
                    bodies.push((depth, interface));
                }
            }
        } else if let Some(&(_, interface)) = bodies.last()
            && depth == bodies.last().unwrap().0 + 1
        {
            // A member directly in an open type's body.
            let member = if words("fun") {
                name_after(code, "fun ")
            } else if words("val") || words("var") {
                name_after(code, if words("val") { "val " } else { "var " })
            } else {
                None
            };
            let overridable = (interface && !words("private") && !words("override") && !words("companion"))
                || words("abstract")
                || words("open");
            if let (Some((column, name)), true) = (member, overridable) {
                found.push(Implementable {
                    line: index,
                    column: offset + column,
                    name,
                    is_type: false,
                });
            }
        }
        let mut in_string = false;
        for c in code.chars() {
            match c {
                '"' => in_string = !in_string,
                '{' if !in_string => depth += 1,
                '}' if !in_string => {
                    depth = depth.saturating_sub(1);
                    while bodies.last().is_some_and(|(at, _)| *at >= depth) {
                        bodies.pop();
                    }
                }
                _ => {}
            }
        }
        if code.contains("/*") && !code.contains("*/") {
            in_block_comment = true;
        }
    }
    found
}

fn rust(text: &str) -> Vec<Implementable> {
    let mut found = Vec::new();
    let mut trait_depth: Option<usize> = None;
    let mut depth = 0usize;
    for (index, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("");
        if has_word(code, "trait")
            && !code.trim_start().starts_with("impl")
            && let Some((column, name)) = name_after(code, "trait ")
        {
            found.push(Implementable {
                line: index,
                column,
                name,
                is_type: true,
            });
            if code.contains('{') {
                trait_depth = Some(depth);
            }
        } else if trait_depth.is_some_and(|at| depth == at + 1)
            && has_word(code, "fn")
            && let Some((column, name)) = name_after(code, "fn ")
        {
            found.push(Implementable {
                line: index,
                column,
                name,
                is_type: false,
            });
        }
        for c in code.chars() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if trait_depth.is_some_and(|at| at >= depth) {
                        trait_depth = None;
                    }
                }
                _ => {}
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(found: &[Implementable]) -> Vec<(usize, &str)> {
        found.iter().map(|i| (i.line, i.name.as_str())).collect()
    }

    #[test]
    fn kotlin_interfaces_open_classes_and_their_members() {
        let text = "interface ProfileDao {\n    fun observeUser(): Flow<User?>\n    suspend fun putUser(user: User)\n    val name: String\n    private fun helper() {}\n}\n\
                    internal class SqlProfileDao : ProfileDao {\n    override fun observeUser() = x\n}\n\
                    abstract class Base {\n    abstract fun build(): Int\n    open val size = 1\n    fun fixed() = 2\n}\n\
                    sealed interface Event\ndata class Plain(val a: Int)\n";
        let found = find("kotlin", text);
        assert_eq!(
            names(&found),
            [
                (0, "ProfileDao"),
                (1, "observeUser"),
                (2, "putUser"),
                (3, "name"),
                (9, "Base"),
                (10, "build"),
                (11, "size"),
                (14, "Event"),
            ]
        );
        assert_eq!(&text.lines().next().unwrap()[found[0].column..][..10], "ProfileDao");
        assert!(found[0].is_type && !found[1].is_type);
    }

    #[test]
    fn rust_traits_and_their_functions() {
        let text = "pub trait Shape: Debug {\n    fn area(&self) -> f32;\n    fn name(&self) -> &str { \"shape\" }\n}\nimpl Shape for Circle {\n    fn area(&self) -> f32 { 1.0 }\n}\n";
        let found = find("rust", text);
        assert_eq!(names(&found), [(0, "Shape"), (1, "area"), (2, "name")]);
    }
}
