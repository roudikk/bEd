//! JDWP's commands, as calls on a connected VM: each sends a command and
//! waits for its reply, keeping what comes meanwhile for later (and
//! placing breakpoints in a class loaded meanwhile at once, so a call that
//! runs code — `toString()` — doesn't wait on its own thread).
//!
//! What doesn't change while the VM runs (a class's signature, methods,
//! fields and line tables) is asked once.
use super::{
    Jvm,
    locations::LineTable,
    wire::{self, Location, Packet, Reader, Value, Writer},
};
use crate::session::Input;
use std::{collections::HashSet, io::Write, time::Duration};

/// Command sets.
pub mod set {
    pub const VM: u8 = 1;
    pub const REFERENCE_TYPE: u8 = 2;
    pub const CLASS_TYPE: u8 = 3;
    pub const METHOD: u8 = 6;
    pub const OBJECT: u8 = 9;
    pub const STRING: u8 = 10;
    pub const THREAD: u8 = 11;
    pub const ARRAY: u8 = 13;
    pub const EVENT_REQUEST: u8 = 15;
    pub const STACK_FRAME: u8 = 16;
    pub const EVENT: u8 = 64;
}

/// Suspend policies.
pub const SUSPEND_THREAD: u8 = 1;
pub const SUSPEND_ALL: u8 = 2;
/// A method's modifier bit: static.
pub const STATIC: i32 = 0x0008;
/// JDWP marks synthetic members with these bits.
pub const SYNTHETIC: i32 = 0xf000_0000u32 as i32;

/// A call that failed: the VM's error code, or the connection's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    Vm(u16),
    Wire(String),
}

impl CallError {
    pub const ABSENT_INFORMATION: u16 = 101;
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Vm(code) => {
                let name = match code {
                    10 => "invalid thread",
                    13 => "the thread isn't suspended by an event",
                    20 => "the object was collected",
                    21 => "invalid class",
                    23 => "invalid method",
                    30 => "invalid frame",
                    35 => "invalid slot",
                    100 => "null",
                    101 => "no debug information",
                    112 => "the VM has ended",
                    _ => "",
                };
                if name.is_empty() {
                    write!(f, "JDWP error {code}")
                } else {
                    write!(f, "{name} (JDWP error {code})")
                }
            }
            CallError::Wire(error) => f.write_str(error),
        }
    }
}

impl From<wire::Short> for CallError {
    fn from(short: wire::Short) -> Self {
        CallError::Wire(short.to_string())
    }
}

impl From<CallError> for String {
    fn from(error: CallError) -> Self {
        error.to_string()
    }
}

pub type Call<T> = Result<T, CallError>;

/// A method of a class.
#[derive(Clone, Debug)]
pub struct Method {
    pub id: u64,
    pub name: String,
    pub signature: String,
    pub modifiers: i32,
}

/// A field of a class.
#[derive(Clone, Debug)]
pub struct Field {
    pub id: u64,
    pub name: String,
    pub signature: String,
    pub modifiers: i32,
}

/// A local variable in a method's variable table.
#[derive(Clone, Debug)]
pub struct Local {
    pub start: u64,
    pub length: u32,
    pub name: String,
    pub signature: String,
    pub slot: i32,
}

impl Jvm {
    pub(super) fn writer(&self) -> Writer {
        Writer::new(self.sizes)
    }

    /// Send a command and wait for its reply's data.
    pub(super) fn call(&mut self, set: u8, command: u8, data: &[u8]) -> Call<Vec<u8>> {
        self.call_within(set, command, data, Duration::from_secs(30))
    }

    pub(super) fn call_within(&mut self, set: u8, command: u8, data: &[u8], timeout: Duration) -> Call<Vec<u8>> {
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        self.stream
            .write_all(&wire::command(id, set, command, data))
            .map_err(|error| CallError::Wire(format!("The VM stopped listening: {error}")))?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let input = self
                .inputs
                .recv_timeout(remaining)
                .map_err(|_| CallError::Wire("The VM didn't answer".into()))?;
            match input {
                Input::Wire(Packet::Reply { id: reply, error, data }) if reply == id => {
                    return if error == 0 { Ok(data) } else { Err(CallError::Vm(error)) };
                }
                Input::Wire(Packet::Command { set: set::EVENT, command: 100, data, .. })
                    if self.depth < 2 && self.only_class_prepares(&data) =>
                {
                    // A class loaded while this call ran code: its
                    // breakpoints now, or the code would wait for them.
                    self.depth += 1;
                    self.handle_events(&data);
                    self.depth -= 1;
                }
                Input::Closed(error) => {
                    self.backlog.push_back(Input::Closed(error.clone()));
                    return Err(CallError::Wire(error.unwrap_or_else(|| "The VM disconnected".into())));
                }
                other => self.backlog.push_back(other),
            }
        }
    }

    // The VM.

    pub(super) fn id_sizes(&mut self) -> Call<wire::IdSizes> {
        let data = self.call(set::VM, 7, &[])?;
        let mut reader = Reader::new(&data, self.sizes);
        Ok(wire::IdSizes {
            field: reader.count()?,
            method: reader.count()?,
            object: reader.count()?,
            reference_type: reader.count()?,
            frame: reader.count()?,
        })
    }

    /// "OpenJDK 64-Bit Server VM 21.0.9".
    pub(super) fn version(&mut self) -> Call<String> {
        let data = self.call(set::VM, 1, &[])?;
        let mut reader = Reader::new(&data, self.sizes);
        let _description = reader.string()?;
        let _major = reader.i32()?;
        let _minor = reader.i32()?;
        let version = reader.string()?;
        let name = reader.string()?;
        Ok(format!("{name} {version}"))
    }

    /// Every class loaded: its type tag, id and signature.
    pub(super) fn all_classes(&mut self) -> Call<Vec<(u8, u64, String)>> {
        let data = self.call(set::VM, 3, &[])?;
        let mut reader = Reader::new(&data, self.sizes);
        let count = reader.count()?;
        let mut classes = Vec::with_capacity(count);
        for _ in 0..count {
            let tag = reader.u8()?;
            let id = reader.reference_type()?;
            let signature = reader.string()?;
            let _status = reader.i32()?;
            classes.push((tag, id, signature));
        }
        Ok(classes)
    }

    /// A loaded class by its signature (`Ljava/util/Collection;`).
    pub(super) fn class_by_signature(&mut self, signature: &str) -> Call<Option<u64>> {
        if let Some(known) = self.cache.by_signature.get(signature) {
            return Ok(*known);
        }
        let mut writer = self.writer();
        writer.string(signature);
        let data = self.call(set::VM, 2, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        let found = if reader.count()? > 0 {
            reader.u8()?;
            Some(reader.reference_type()?)
        } else {
            None
        };
        self.cache.by_signature.insert(signature.to_owned(), found);
        Ok(found)
    }

    pub(super) fn all_threads(&mut self) -> Call<Vec<u64>> {
        let data = self.call(set::VM, 4, &[])?;
        let mut reader = Reader::new(&data, self.sizes);
        let count = reader.count()?;
        (0..count).map(|_| reader.object().map_err(Into::into)).collect()
    }

    pub(super) fn suspend_all(&mut self) -> Call<()> {
        self.call(set::VM, 8, &[]).map(|_| ())
    }

    pub(super) fn resume_all(&mut self) -> Call<()> {
        self.call(set::VM, 9, &[]).map(|_| ())
    }

    pub(super) fn exit(&mut self, code: i32) -> Call<()> {
        let mut writer = self.writer();
        writer.i32(code);
        self.call_within(set::VM, 10, &writer.bytes, Duration::from_secs(3)).map(|_| ())
    }

    // Types.

    pub(super) fn signature(&mut self, class: u64) -> Call<String> {
        if let Some(known) = self.cache.signatures.get(&class) {
            return Ok(known.clone());
        }
        let mut writer = self.writer();
        writer.reference_type(class);
        let data = self.call(set::REFERENCE_TYPE, 1, &writer.bytes)?;
        let signature = Reader::new(&data, self.sizes).string()?;
        self.cache.signatures.insert(class, signature.clone());
        Ok(signature)
    }

    /// The source file a class says it's from (`Main.kt`).
    pub(super) fn source_name(&mut self, class: u64) -> Call<Option<String>> {
        if let Some(known) = self.cache.source_names.get(&class) {
            return Ok(known.clone());
        }
        let mut writer = self.writer();
        writer.reference_type(class);
        let name = match self.call(set::REFERENCE_TYPE, 7, &writer.bytes) {
            Ok(data) => Some(Reader::new(&data, self.sizes).string()?),
            Err(CallError::Vm(CallError::ABSENT_INFORMATION)) => None,
            Err(error) => return Err(error),
        };
        self.cache.source_names.insert(class, name.clone());
        Ok(name)
    }

    pub(super) fn methods(&mut self, class: u64) -> Call<Vec<Method>> {
        if let Some(known) = self.cache.methods.get(&class) {
            return Ok(known.clone());
        }
        let mut writer = self.writer();
        writer.reference_type(class);
        let data = self.call(set::REFERENCE_TYPE, 5, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        let count = reader.count()?;
        let mut methods = Vec::with_capacity(count);
        for _ in 0..count {
            methods.push(Method {
                id: reader.method()?,
                name: reader.string()?,
                signature: reader.string()?,
                modifiers: reader.i32()?,
            });
        }
        self.cache.methods.insert(class, methods.clone());
        Ok(methods)
    }

    /// A class's own fields (not its superclasses').
    pub(super) fn fields(&mut self, class: u64) -> Call<Vec<Field>> {
        if let Some(known) = self.cache.fields.get(&class) {
            return Ok(known.clone());
        }
        let mut writer = self.writer();
        writer.reference_type(class);
        let data = self.call(set::REFERENCE_TYPE, 4, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        let count = reader.count()?;
        let mut fields = Vec::with_capacity(count);
        for _ in 0..count {
            fields.push(Field {
                id: reader.field()?,
                name: reader.string()?,
                signature: reader.string()?,
                modifiers: reader.i32()?,
            });
        }
        self.cache.fields.insert(class, fields.clone());
        Ok(fields)
    }

    pub(super) fn superclass(&mut self, class: u64) -> Call<Option<u64>> {
        if let Some(known) = self.cache.superclasses.get(&class) {
            return Ok(*known);
        }
        let mut writer = self.writer();
        writer.reference_type(class);
        let superclass = match self.call(set::CLASS_TYPE, 1, &writer.bytes) {
            Ok(data) => Some(Reader::new(&data, self.sizes).reference_type()?).filter(|id| *id != 0),
            // An interface or array has none.
            Err(CallError::Vm(_)) => None,
            Err(error) => return Err(error),
        };
        self.cache.superclasses.insert(class, superclass);
        Ok(superclass)
    }

    fn interfaces(&mut self, class: u64) -> Call<Vec<u64>> {
        let mut writer = self.writer();
        writer.reference_type(class);
        let data = self.call(set::REFERENCE_TYPE, 10, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        let count = reader.count()?;
        (0..count).map(|_| reader.reference_type().map_err(Into::into)).collect()
    }

    /// The signatures of a class and everything it extends or implements.
    pub(super) fn supertypes(&mut self, class: u64) -> Call<HashSet<String>> {
        if let Some(known) = self.cache.supertypes.get(&class) {
            return Ok(known.clone());
        }
        let mut found = HashSet::new();
        let mut seen = HashSet::new();
        let mut queue = vec![class];
        while let Some(next) = queue.pop() {
            if !seen.insert(next) {
                continue;
            }
            found.insert(self.signature(next)?);
            if let Some(superclass) = self.superclass(next)? {
                queue.push(superclass);
            }
            queue.extend(self.interfaces(next).unwrap_or_default());
        }
        self.cache.supertypes.insert(class, found.clone());
        Ok(found)
    }

    /// A method's line table, if it has one (not native or abstract, and
    /// compiled with line numbers).
    pub(super) fn line_table(&mut self, class: u64, method: u64) -> Call<Option<LineTable>> {
        if let Some(known) = self.cache.line_tables.get(&(class, method)) {
            return Ok(known.clone());
        }
        let mut writer = self.writer();
        writer.reference_type(class).method(method);
        let table = match self.call(set::METHOD, 1, &writer.bytes) {
            Ok(data) => {
                let mut reader = Reader::new(&data, self.sizes);
                let _start = reader.u64()?;
                let _end = reader.u64()?;
                let count = reader.count()?;
                let mut table = Vec::with_capacity(count);
                for _ in 0..count {
                    table.push((reader.u64()?, reader.i32()?));
                }
                Some(table)
            }
            Err(CallError::Vm(_)) => None,
            Err(error) => return Err(error),
        };
        self.cache.line_tables.insert((class, method), table.clone());
        Ok(table)
    }

    /// A method's local variables, as compiled (`None` without debug
    /// information).
    pub(super) fn variable_table(&mut self, class: u64, method: u64) -> Call<Option<Vec<Local>>> {
        if let Some(known) = self.cache.variable_tables.get(&(class, method)) {
            return Ok(known.clone());
        }
        let mut writer = self.writer();
        writer.reference_type(class).method(method);
        let table = match self.call(set::METHOD, 2, &writer.bytes) {
            Ok(data) => {
                let mut reader = Reader::new(&data, self.sizes);
                let _arguments = reader.i32()?;
                let count = reader.count()?;
                let mut locals = Vec::with_capacity(count);
                for _ in 0..count {
                    locals.push(Local {
                        start: reader.u64()?,
                        name: reader.string()?,
                        signature: reader.string()?,
                        length: reader.i32()? as u32,
                        slot: reader.i32()?,
                    });
                }
                Some(locals)
            }
            Err(CallError::Vm(_)) => None,
            Err(error) => return Err(error),
        };
        self.cache.variable_tables.insert((class, method), table.clone());
        Ok(table)
    }

    // Threads and frames.

    pub(super) fn thread_name(&mut self, thread: u64) -> Call<String> {
        let mut writer = self.writer();
        writer.object(thread);
        let data = self.call(set::THREAD, 1, &writer.bytes)?;
        Ok(Reader::new(&data, self.sizes).string()?)
    }

    /// A thread's status (1 running, 2 sleeping, 3 on a monitor, 4 waiting)
    /// and whether it's suspended.
    pub(super) fn thread_status(&mut self, thread: u64) -> Call<(i32, bool)> {
        let mut writer = self.writer();
        writer.object(thread);
        let data = self.call(set::THREAD, 4, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        Ok((reader.i32()?, reader.i32()? & 1 != 0))
    }

    pub(super) fn resume_thread(&mut self, thread: u64) -> Call<()> {
        let mut writer = self.writer();
        writer.object(thread);
        self.call(set::THREAD, 3, &writer.bytes).map(|_| ())
    }

    /// A suspended thread's frames, the innermost first.
    pub(super) fn thread_frames(&mut self, thread: u64) -> Call<Vec<(u64, Location)>> {
        let mut writer = self.writer();
        writer.object(thread).i32(0).i32(-1);
        let data = self.call(set::THREAD, 6, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        let count = reader.count()?;
        let mut frames = Vec::with_capacity(count);
        for _ in 0..count {
            frames.push((reader.frame()?, reader.location()?));
        }
        Ok(frames)
    }

    /// The values in a frame's slots, each read as its signature says.
    pub(super) fn frame_values(&mut self, thread: u64, frame: u64, slots: &[(i32, u8)]) -> Call<Vec<Value>> {
        let mut writer = self.writer();
        writer.object(thread).frame(frame).i32(slots.len() as i32);
        for (slot, tag) in slots {
            writer.i32(*slot).u8(*tag);
        }
        let data = self.call(set::STACK_FRAME, 1, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        let count = reader.count()?;
        (0..count).map(|_| reader.value().map_err(Into::into)).collect()
    }

    pub(super) fn this_object(&mut self, thread: u64, frame: u64) -> Call<Value> {
        let mut writer = self.writer();
        writer.object(thread).frame(frame);
        let data = self.call(set::STACK_FRAME, 3, &writer.bytes)?;
        Ok(Reader::new(&data, self.sizes).value()?)
    }

    // Objects.

    pub(super) fn object_class(&mut self, object: u64) -> Call<u64> {
        let mut writer = self.writer();
        writer.object(object);
        let data = self.call(set::OBJECT, 1, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        reader.u8()?;
        Ok(reader.reference_type()?)
    }

    pub(super) fn field_values(&mut self, object: u64, fields: &[u64]) -> Call<Vec<Value>> {
        let mut writer = self.writer();
        writer.object(object).i32(fields.len() as i32);
        for field in fields {
            writer.field(*field);
        }
        let data = self.call(set::OBJECT, 2, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        let count = reader.count()?;
        (0..count).map(|_| reader.value().map_err(Into::into)).collect()
    }

    pub(super) fn string_value(&mut self, object: u64) -> Call<String> {
        let mut writer = self.writer();
        writer.object(object);
        let data = self.call(set::STRING, 1, &writer.bytes)?;
        Ok(Reader::new(&data, self.sizes).string()?)
    }

    pub(super) fn array_length(&mut self, array: u64) -> Call<usize> {
        let mut writer = self.writer();
        writer.object(array);
        let data = self.call(set::ARRAY, 1, &writer.bytes)?;
        Ok(Reader::new(&data, self.sizes).count()?)
    }

    pub(super) fn array_values(&mut self, array: u64, first: usize, length: usize) -> Call<Vec<Value>> {
        let mut writer = self.writer();
        writer.object(array).i32(first as i32).i32(length as i32);
        let data = self.call(set::ARRAY, 2, &writer.bytes)?;
        let mut reader = Reader::new(&data, self.sizes);
        let tag = reader.u8()?;
        let count = reader.count()?;
        let primitive = matches!(tag, b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' | b'F' | b'D');
        (0..count)
            .map(|_| {
                if primitive {
                    reader.untagged(tag)
                } else {
                    reader.value()
                }
                .map_err(Into::into)
            })
            .collect()
    }

    /// Call `method` (of `class`, no arguments) on `object` in `thread`, the
    /// other threads staying suspended. Its result, or the exception it
    /// threw as an error.
    pub(super) fn invoke(&mut self, object: u64, thread: u64, class: u64, method: u64) -> Call<Value> {
        let mut writer = self.writer();
        writer
            .object(object)
            .object(thread)
            .reference_type(class)
            .method(method)
            .i32(0)
            // INVOKE_SINGLE_THREADED.
            .i32(1);
        let data = self.call_within(set::OBJECT, 6, &writer.bytes, Duration::from_secs(5))?;
        let mut reader = Reader::new(&data, self.sizes);
        let result = reader.value()?;
        let exception = reader.value()?;
        if exception.object().is_some() {
            return Err(CallError::Wire("it threw an exception".into()));
        }
        Ok(result)
    }

    // Event requests.

    /// Ask for events of `kind`, with `modifiers` (their count and bytes).
    pub(super) fn request_events(&mut self, kind: u8, policy: u8, modifiers: (i32, Vec<u8>)) -> Call<i32> {
        let mut writer = self.writer();
        writer.u8(kind).u8(policy).i32(modifiers.0);
        writer.bytes.extend_from_slice(&modifiers.1);
        let data = self.call(set::EVENT_REQUEST, 1, &writer.bytes)?;
        Ok(Reader::new(&data, self.sizes).i32()?)
    }

    pub(super) fn clear_events(&mut self, kind: u8, request: i32) -> Call<()> {
        let mut writer = self.writer();
        writer.u8(kind).i32(request);
        self.call(set::EVENT_REQUEST, 2, &writer.bytes).map(|_| ())
    }
}
