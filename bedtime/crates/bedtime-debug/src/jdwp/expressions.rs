//! The expressions a JVM session understands without a compiler: a path
//! from a variable through fields and indices (`point.x`, `this.items[0]`,
//! `names.size`), for watches and hovering; and a breakpoint's condition,
//! a path or two compared (`count > 3`, `name == "bEd"`, `node != null`).

/// A step along a path.
#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Name(String),
    Index(usize),
}

/// `a.b[2].c` as its steps.
pub fn parse_path(text: &str) -> Result<Vec<Segment>, String> {
    let text = text.trim();
    let mut segments = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('[') {
            let (index, after) = after.split_once(']').ok_or("a [ without its ]")?;
            let index = index
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("{index} isn't an index"))?;
            segments.push(Segment::Index(index));
            rest = after;
            continue;
        }
        let rest_after_dot = if segments.is_empty() {
            rest
        } else {
            rest.strip_prefix('.').ok_or_else(|| format!("Can't read {text}"))?
        };
        let end = rest_after_dot
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .unwrap_or(rest_after_dot.len());
        if end == 0 {
            return Err(format!("Can't read {text}: only names, fields and [indices] are understood"));
        }
        segments.push(Segment::Name(rest_after_dot[..end].to_owned()));
        rest = &rest_after_dot[end..];
    }
    if segments.is_empty() {
        return Err("Nothing to evaluate".into());
    }
    Ok(segments)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// What a side of a condition is.
#[derive(Clone, Debug, PartialEq)]
pub enum Operand {
    Path(Vec<Segment>),
    Literal(Scalar),
}

/// A value as a condition compares it.
#[derive(Clone, Debug, PartialEq)]
pub enum Scalar {
    Number(f64),
    Text(String),
    Bool(bool),
    Null,
    /// Another object, by id.
    Object(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub left: Operand,
    /// A comparison, or none: `left` is true or false itself.
    pub compare: Option<(Op, Operand)>,
}

fn operand(text: &str) -> Result<Operand, String> {
    let text = text.trim();
    let literal = match text {
        "true" => Some(Scalar::Bool(true)),
        "false" => Some(Scalar::Bool(false)),
        "null" => Some(Scalar::Null),
        _ if text.len() >= 2 && (text.starts_with('"') && text.ends_with('"') || text.starts_with('\'') && text.ends_with('\'')) => {
            Some(Scalar::Text(text[1..text.len() - 1].to_owned()))
        }
        _ => text
            .trim_end_matches(['L', 'l', 'f', 'F', 'd', 'D'])
            .parse::<f64>()
            .ok()
            .map(Scalar::Number),
    };
    match literal {
        Some(literal) => Ok(Operand::Literal(literal)),
        None => parse_path(text).map(Operand::Path),
    }
}

/// A condition as written.
pub fn parse_condition(text: &str) -> Result<Condition, String> {
    let operators = [
        ("==", Op::Eq),
        ("!=", Op::Ne),
        ("<=", Op::Le),
        (">=", Op::Ge),
        ("<", Op::Lt),
        (">", Op::Gt),
    ];
    // Outside quotes.
    let mut quoted = None;
    for (at, c) in text.char_indices() {
        match (quoted, c) {
            (None, '"' | '\'') => quoted = Some(c),
            (Some(q), c) if c == q => quoted = None,
            (None, _) => {
                if let Some((symbol, op)) = operators.iter().find(|(symbol, _)| text[at..].starts_with(symbol)) {
                    return Ok(Condition {
                        left: operand(&text[..at])?,
                        compare: Some((*op, operand(&text[at + symbol.len()..])?)),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(Condition {
        left: operand(text)?,
        compare: None,
    })
}

/// `left op right`, if they can be compared.
pub fn compare(left: &Scalar, op: Op, right: &Scalar) -> Option<bool> {
    use std::cmp::Ordering;
    let ordering = match (left, right) {
        (Scalar::Number(a), Scalar::Number(b)) => a.partial_cmp(b)?,
        (Scalar::Text(a), Scalar::Text(b)) => a.cmp(b),
        (Scalar::Bool(a), Scalar::Bool(b)) => a.cmp(b),
        (Scalar::Null, Scalar::Null) => Ordering::Equal,
        (Scalar::Object(a), Scalar::Object(b)) if matches!(op, Op::Eq | Op::Ne) => {
            if a == b { Ordering::Equal } else { Ordering::Less }
        }
        (Scalar::Null, _) | (_, Scalar::Null) if matches!(op, Op::Eq | Op::Ne) => Ordering::Less,
        _ => return None,
    };
    Some(match op {
        Op::Eq => ordering == Ordering::Equal,
        Op::Ne => ordering != Ordering::Equal,
        Op::Lt => ordering == Ordering::Less,
        Op::Le => ordering != Ordering::Greater,
        Op::Gt => ordering == Ordering::Greater,
        Op::Ge => ordering != Ordering::Less,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_names_fields_and_indices() {
        assert_eq!(
            parse_path("this.items[2].name").unwrap(),
            [
                Segment::Name("this".into()),
                Segment::Name("items".into()),
                Segment::Index(2),
                Segment::Name("name".into()),
            ]
        );
        assert_eq!(parse_path("x").unwrap(), [Segment::Name("x".into())]);
        assert!(parse_path("a + b").is_err());
        assert!(parse_path("").is_err());
    }

    #[test]
    fn conditions_compare_paths_with_literals() {
        let condition = parse_condition("count >= 3").unwrap();
        assert_eq!(condition.left, Operand::Path(vec![Segment::Name("count".into())]));
        assert_eq!(condition.compare, Some((Op::Ge, Operand::Literal(Scalar::Number(3.0)))));
        let condition = parse_condition("name == \"a<b\"").unwrap();
        assert_eq!(condition.compare, Some((Op::Eq, Operand::Literal(Scalar::Text("a<b".into())))));
        let condition = parse_condition("done").unwrap();
        assert_eq!(condition.compare, None);
        let condition = parse_condition("node != null").unwrap();
        assert_eq!(condition.compare, Some((Op::Ne, Operand::Literal(Scalar::Null))));
    }

    #[test]
    fn scalars_compare_as_their_kind_does() {
        assert_eq!(compare(&Scalar::Number(4.0), Op::Gt, &Scalar::Number(3.0)), Some(true));
        assert_eq!(compare(&Scalar::Text("a".into()), Op::Eq, &Scalar::Text("a".into())), Some(true));
        assert_eq!(compare(&Scalar::Object(5), Op::Ne, &Scalar::Null), Some(true));
        assert_eq!(compare(&Scalar::Null, Op::Eq, &Scalar::Null), Some(true));
        assert_eq!(compare(&Scalar::Text("a".into()), Op::Lt, &Scalar::Number(1.0)), None);
    }
}
