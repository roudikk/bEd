//! Values as IntelliJ shows them: a string in quotes, a boxed number as
//! its number, a collection or map by its size with its elements as
//! members, an array by its type and length, and any other object as
//! `{Point@123}` with its `toString()` when its class has one of its own,
//! its fields as members.
//!
//! Watches and conditions are paths read the same way: a frame's variable
//! (or `this`, or a field of it), then fields and indices.
use super::{
    Jvm, Members, Placed,
    expressions::{self, Operand, Scalar, Segment},
    locations,
    vm::{CallError, STATIC, SYNTHETIC},
    wire::Value,
};
use crate::session::Variable;

/// Elements shown of an array or collection.
const ELEMENTS: usize = 100;

const BOXES: &[&str] = &[
    "Ljava/lang/Integer;",
    "Ljava/lang/Long;",
    "Ljava/lang/Short;",
    "Ljava/lang/Byte;",
    "Ljava/lang/Character;",
    "Ljava/lang/Boolean;",
    "Ljava/lang/Float;",
    "Ljava/lang/Double;",
];

/// A string as code writes it, shortened if long.
fn quoted(text: &str) -> String {
    let mut shown: String = text.chars().take(200).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }
    format!("\"{}\"", shown.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"))
}

/// A primitive's text.
fn primitive(value: &Value) -> Option<(String, &'static str)> {
    Some(match value {
        Value::Void => ("void".into(), "void"),
        Value::Boolean(v) => (v.to_string(), "boolean"),
        Value::Byte(v) => (v.to_string(), "byte"),
        Value::Char(v) => (
            format!("'{}' {v}", char::from_u32(*v as u32).unwrap_or('?')),
            "char",
        ),
        Value::Short(v) => (v.to_string(), "short"),
        Value::Int(v) => (v.to_string(), "int"),
        Value::Long(v) => (v.to_string(), "long"),
        Value::Float(v) => (v.to_string(), "float"),
        Value::Double(v) => (v.to_string(), "double"),
        Value::Object(..) => return None,
    })
}

impl Jvm {
    fn reference(&mut self, members: Members) -> u64 {
        self.refs.push(members);
        self.refs.len() as u64
    }

    /// A frame's variables: `this`, then the arguments and locals in scope.
    pub(super) fn locals(&mut self, handle: u64) -> Result<Vec<Variable>, String> {
        let (thread, frame, location) = self.frame(handle)?;
        let method = self
            .methods(location.class)?
            .into_iter()
            .find(|method| method.id == location.method)
            .ok_or("Unknown method")?;
        let mut variables = Vec::new();
        if method.modifiers & STATIC == 0
            && let Ok(this) = self.this_object(thread, frame)
            && this.object().is_some()
        {
            variables.push(self.variable("this", this)?);
        }
        let Some(table) = self.variable_table(location.class, location.method)? else {
            variables.push(Variable::leaf("", "Variables debug info not available", ""));
            return Ok(variables);
        };
        let mut visible: Vec<_> = table
            .into_iter()
            .filter(|local| {
                local.start <= location.index
                    && location.index < local.start + local.length as u64
                    // Kotlin's markers for inlined code.
                    && !local.name.starts_with("$i$")
                    && !local.name.is_empty()
                    // `this` is shown already, first.
                    && local.name != "this"
            })
            .collect();
        visible.sort_by_key(|local| local.slot);
        let slots: Vec<(i32, u8)> = visible
            .iter()
            .map(|local| (local.slot, Value::tag_of(&local.signature)))
            .collect();
        let values = self.frame_values(thread, frame, &slots)?;
        for (local, value) in visible.iter().zip(values) {
            let mut variable = self.variable(&local.name, value)?;
            if variable.kind.is_empty() {
                variable.kind = locations::type_name(&local.signature);
            }
            variables.push(variable);
        }
        Ok(variables)
    }

    /// A value as a variable named `name`.
    pub(super) fn variable(&mut self, name: &str, value: Value) -> Result<Variable, String> {
        if let Some((text, kind)) = primitive(&value) {
            return Ok(Variable::leaf(name, text, kind));
        }
        let Value::Object(tag, id) = value else {
            unreachable!("primitives are above");
        };
        if id == 0 {
            return Ok(Variable::leaf(name, "null", ""));
        }
        if tag == b's' {
            let text = self.string_value(id)?;
            return Ok(Variable::leaf(name, quoted(&text), "String"));
        }
        let class = self.object_class(id)?;
        let signature = self.signature(class)?;
        let kind = locations::type_name(&signature);
        if tag == b'[' {
            let length = self.array_length(id)?;
            let element = locations::type_name(&signature[1..]);
            let reference = if length > 0 { self.reference(Members::Array(id)) } else { 0 };
            return Ok(Variable {
                name: name.to_owned(),
                value: format!("{{{element}[{length}]@{id}}}"),
                kind,
                reference,
            });
        }
        if BOXES.contains(&signature.as_str())
            && let Some(field) = self.fields(class)?.into_iter().find(|f| f.name == "value")
            && let Some(inner) = self.field_values(id, &[field.id])?.into_iter().next()
            && let Some((text, _)) = primitive(&inner)
        {
            return Ok(Variable::leaf(name, text, kind));
        }
        let supertypes = self.supertypes(class)?;
        for (interface, members) in [
            ("Ljava/util/Collection;", Members::Collection(id)),
            ("Ljava/util/Map;", Members::Map(id)),
        ] {
            if supertypes.contains(interface)
                && let Ok(Value::Int(size)) = self.invoke_named(id, interface, "size", "()I")
            {
                let reference = if size > 0 { self.reference(members) } else { 0 };
                return Ok(Variable {
                    name: name.to_owned(),
                    value: format!("size = {size}"),
                    kind,
                    reference,
                });
            }
        }
        let mut text = format!("{{{kind}@{id}}}");
        if let Some(shown) = self.own_to_string(id, class)? {
            text.push(' ');
            text.push_str(&quoted(&shown));
        }
        let has_fields = !self.instance_fields(class)?.is_empty();
        let reference = if has_fields { self.reference(Members::Fields(id)) } else { 0 };
        Ok(Variable {
            name: name.to_owned(),
            value: text,
            kind,
            reference,
        })
    }

    /// What `toString()` says of an object whose class (or a superclass
    /// other than `Object`) has its own; code runs only in a thread an
    /// event stopped.
    fn own_to_string(&mut self, object: u64, class: u64) -> Result<Option<String>, String> {
        if !self.by_event {
            return Ok(None);
        }
        let Some(thread) = self.thread else {
            return Ok(None);
        };
        let mut next = Some(class);
        while let Some(class) = next {
            let signature = self.signature(class)?;
            if signature == "Ljava/lang/Object;" {
                return Ok(None);
            }
            if let Some(method) = self
                .methods(class)?
                .into_iter()
                .find(|m| m.name == "toString" && m.signature == "()Ljava/lang/String;")
            {
                return Ok(match self.invoke(object, thread, class, method.id) {
                    Ok(Value::Object(_, text)) if text != 0 => Some(self.string_value(text)?),
                    _ => None,
                });
            }
            next = self.superclass(class)?;
        }
        Ok(None)
    }

    /// Call a method of `interface` (a signature) on `object`.
    fn invoke_named(&mut self, object: u64, interface: &str, name: &str, signature: &str) -> Result<Value, String> {
        if !self.by_event {
            return Err("Code runs only where a breakpoint or step stopped".into());
        }
        let thread = self.thread.ok_or("Not stopped")?;
        let class = self
            .class_by_signature(interface)?
            .ok_or_else(|| format!("{interface} isn't loaded"))?;
        let method = self
            .methods(class)?
            .into_iter()
            .find(|m| m.name == name && m.signature == signature)
            .ok_or_else(|| format!("{interface} has no {name}"))?;
        self.invoke(object, thread, class, method.id).map_err(Into::into)
    }

    /// A class's instance fields, its superclasses' first.
    fn instance_fields(&mut self, class: u64) -> Result<Vec<super::vm::Field>, CallError> {
        let mut chain = vec![class];
        while let Some(superclass) = self.superclass(*chain.last().unwrap())? {
            chain.push(superclass);
        }
        let mut fields = Vec::new();
        for class in chain.into_iter().rev() {
            fields.extend(
                self.fields(class)?
                    .into_iter()
                    .filter(|f| f.modifiers & STATIC == 0 && f.modifiers & SYNTHETIC == 0),
            );
        }
        Ok(fields)
    }

    /// A variable's members, by its reference.
    pub(super) fn children(&mut self, reference: u64) -> Result<Vec<Variable>, String> {
        let members = *self
            .refs
            .get(reference as usize - 1)
            .ok_or("Those values are gone: the program has run since")?;
        match members {
            Members::Fields(object) => {
                let class = self.object_class(object)?;
                let fields = self.instance_fields(class)?;
                let ids: Vec<u64> = fields.iter().map(|f| f.id).collect();
                let values = self.field_values(object, &ids)?;
                fields
                    .iter()
                    .zip(values)
                    .map(|(field, value)| {
                        let mut variable = self.variable(&field.name, value)?;
                        if variable.kind.is_empty() {
                            variable.kind = locations::type_name(&field.signature);
                        }
                        Ok(variable)
                    })
                    .collect()
            }
            Members::Array(array) => self.elements(array),
            Members::Collection(collection) => {
                let array = self
                    .invoke_named(collection, "Ljava/util/Collection;", "toArray", "()[Ljava/lang/Object;")?
                    .object()
                    .ok_or("No elements")?;
                self.elements(array)
            }
            Members::Map(map) => {
                let entries = self
                    .invoke_named(map, "Ljava/util/Map;", "entrySet", "()Ljava/util/Set;")?
                    .object()
                    .ok_or("No entries")?;
                let array = self
                    .invoke_named(entries, "Ljava/util/Collection;", "toArray", "()[Ljava/lang/Object;")?
                    .object()
                    .ok_or("No entries")?;
                let length = self.array_length(array)?.min(ELEMENTS);
                let mut variables = Vec::new();
                for entry in self.array_values(array, 0, length)? {
                    let Some(entry) = entry.object() else { continue };
                    let key = self.invoke_named(entry, "Ljava/util/Map$Entry;", "getKey", "()Ljava/lang/Object;")?;
                    let value = self.invoke_named(entry, "Ljava/util/Map$Entry;", "getValue", "()Ljava/lang/Object;")?;
                    let key = self.variable("", key)?.value;
                    variables.push(self.variable(&key, value)?);
                }
                Ok(variables)
            }
        }
    }

    fn elements(&mut self, array: u64) -> Result<Vec<Variable>, String> {
        let length = self.array_length(array)?;
        let shown = length.min(ELEMENTS);
        let values = self.array_values(array, 0, shown)?;
        let mut variables = Vec::with_capacity(shown + 1);
        for (index, value) in values.into_iter().enumerate() {
            variables.push(self.variable(&format!("[{index}]"), value)?);
        }
        if length > shown {
            variables.push(Variable::leaf("", format!("… {} more", length - shown), ""));
        }
        Ok(variables)
    }

    /// The value at `path` in `frame`.
    fn path_value(&mut self, handle: u64, path: &[Segment]) -> Result<Value, String> {
        let (thread, frame, location) = self.frame(handle)?;
        let Some(Segment::Name(first)) = path.first() else {
            return Err("A path starts with a name".into());
        };
        let mut value = if first == "this" {
            self.this_object(thread, frame)?
        } else {
            let local = self
                .variable_table(location.class, location.method)?
                .unwrap_or_default()
                .into_iter()
                .find(|local| {
                    &local.name == first
                        && local.start <= location.index
                        && location.index < local.start + local.length as u64
                });
            match local {
                Some(local) => self
                    .frame_values(thread, frame, &[(local.slot, Value::tag_of(&local.signature))])?
                    .into_iter()
                    .next()
                    .ok_or("No value")?,
                None => {
                    // A field of `this`.
                    let this = self.this_object(thread, frame).ok().and_then(|v| v.object());
                    let this = this.ok_or_else(|| format!("Cannot find local variable '{first}'"))?;
                    self.field(this, first)?
                        .ok_or_else(|| format!("Cannot find local variable '{first}'"))?
                }
            }
        };
        for segment in &path[1..] {
            let object = value.object().ok_or("null")?;
            value = match segment {
                Segment::Name(name) => {
                    if let Value::Object(b'[', _) = value
                        && (name == "length" || name == "size")
                    {
                        Value::Int(self.array_length(object)? as i32)
                    } else if let Some(field) = self.field(object, name)? {
                        field
                    } else if name == "size" {
                        self.invoke_named(object, "Ljava/util/Collection;", "size", "()I")
                            .or_else(|_| self.invoke_named(object, "Ljava/util/Map;", "size", "()I"))?
                    } else {
                        return Err(format!("There's no field {name}"));
                    }
                }
                Segment::Index(index) => {
                    let array = if let Value::Object(b'[', _) = value {
                        object
                    } else {
                        self.invoke_named(object, "Ljava/util/Collection;", "toArray", "()[Ljava/lang/Object;")?
                            .object()
                            .ok_or("No elements")?
                    };
                    if *index >= self.array_length(array)? {
                        return Err(format!("Index {index} is out of bounds"));
                    }
                    self.array_values(array, *index, 1)?.into_iter().next().ok_or("No value")?
                }
            };
        }
        Ok(value)
    }

    /// An object's field `name` (its class's or a superclass's).
    fn field(&mut self, object: u64, name: &str) -> Result<Option<Value>, String> {
        let class = self.object_class(object)?;
        let field = self.instance_fields(class)?.into_iter().rev().find(|f| f.name == name);
        Ok(match field {
            Some(field) => self.field_values(object, &[field.id])?.into_iter().next(),
            None => None,
        })
    }

    /// A watch's value.
    pub(super) fn evaluate(&mut self, frame: u64, expression: &str) -> Result<Variable, String> {
        let path = expressions::parse_path(expression)?;
        let value = self.path_value(frame, &path)?;
        self.variable(expression.trim(), value)
    }

    /// A value as a condition compares it.
    fn scalar(&mut self, value: Value) -> Result<Scalar, String> {
        Ok(match value {
            Value::Boolean(v) => Scalar::Bool(v),
            Value::Byte(v) => Scalar::Number(v as f64),
            Value::Char(v) => Scalar::Number(v as f64),
            Value::Short(v) => Scalar::Number(v as f64),
            Value::Int(v) => Scalar::Number(v as f64),
            Value::Long(v) => Scalar::Number(v as f64),
            Value::Float(v) => Scalar::Number(v as f64),
            Value::Double(v) => Scalar::Number(v),
            Value::Void => Scalar::Null,
            Value::Object(_, 0) => Scalar::Null,
            Value::Object(b's', id) => Scalar::Text(self.string_value(id)?),
            Value::Object(_, id) => {
                let class = self.object_class(id)?;
                if BOXES.contains(&self.signature(class)?.as_str())
                    && let Some(field) = self.fields(class)?.into_iter().find(|f| f.name == "value")
                    && let Some(inner) = self.field_values(id, &[field.id])?.into_iter().next()
                {
                    return self.scalar(inner);
                }
                Scalar::Object(id)
            }
        })
    }

    fn operand(&mut self, frame: u64, operand: &Operand) -> Result<Scalar, String> {
        match operand {
            Operand::Literal(literal) => Ok(literal.clone()),
            Operand::Path(path) => {
                let value = self.path_value(frame, path)?;
                self.scalar(value)
            }
        }
    }

    /// A logpoint's `message` where `thread` stopped: each `{expression}`
    /// (a variable, a field path) replaced by its value.
    pub(super) fn log_message(&mut self, thread: u64, message: &str) -> String {
        self.thread = Some(thread);
        self.by_event = true;
        let mut out = String::new();
        let mut rest = message;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let Some(close) = after.find('}') else {
                out.push_str(&rest[open..]);
                rest = "";
                break;
            };
            let expression = after[..close].trim();
            let value = (|| -> Result<String, String> {
                let parsed = expressions::parse_condition(expression)?;
                let frame = self.frame_handle(thread, 0);
                Ok(match self.operand(frame, &parsed.left)? {
                    Scalar::Number(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", n as i64),
                    Scalar::Number(n) => n.to_string(),
                    Scalar::Text(text) => text,
                    Scalar::Bool(b) => b.to_string(),
                    Scalar::Null => "null".into(),
                    Scalar::Object(id) => format!("@{id}"),
                })
            })();
            out.push_str(&value.unwrap_or_else(|error| format!("<{expression}: {error}>")));
            rest = &after[close + 1..];
        }
        out.push_str(rest);
        out
    }

    /// Whether a breakpoint's condition holds where `thread` stopped. One
    /// that can't be read stops there, as IntelliJ does, and says why.
    pub(super) fn condition_holds(&mut self, thread: u64, condition: &str, placed: &Placed) -> bool {
        self.thread = Some(thread);
        self.by_event = true;
        let result = (|| -> Result<bool, String> {
            let parsed = expressions::parse_condition(condition)?;
            let frame = self.frame_handle(thread, 0);
            let left = self.operand(frame, &parsed.left)?;
            match &parsed.compare {
                None => match left {
                    Scalar::Bool(holds) => Ok(holds),
                    _ => Err("The condition isn't true or false".into()),
                },
                Some((op, right)) => {
                    let right = self.operand(frame, right)?;
                    expressions::compare(&left, *op, &right).ok_or_else(|| "Those can't be compared".into())
                }
            }
        })();
        match result {
            Ok(holds) => holds,
            Err(error) => {
                let name = placed.file.file_name().unwrap_or_default().to_string_lossy();
                self.say(format!(
                    "The condition of the breakpoint at {name}:{} can't be evaluated ({condition}): {error}\n",
                    placed.line + 1
                ));
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_and_primitives_read_as_code_writes_them() {
        assert_eq!(quoted("a\"b\n"), "\"a\\\"b\\n\"");
        assert_eq!(primitive(&Value::Int(3)), Some(("3".into(), "int")));
        assert_eq!(primitive(&Value::Char(65)), Some(("'A' 65".into(), "char")));
        assert_eq!(primitive(&Value::Object(b'L', 1)), None);
    }
}
