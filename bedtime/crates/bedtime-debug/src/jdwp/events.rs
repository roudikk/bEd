//! The events a JVM sends (JDWP's Event.Composite), read from its data:
//! breakpoints hit, steps done, classes loaded, the VM starting and dying.
use super::wire::{IdSizes, Location, Reader, Short};

pub const SINGLE_STEP: u8 = 1;
pub const BREAKPOINT: u8 = 2;
pub const EXCEPTION: u8 = 4;
pub const THREAD_START: u8 = 6;
pub const THREAD_DEATH: u8 = 7;
pub const CLASS_PREPARE: u8 = 8;
pub const CLASS_UNLOAD: u8 = 9;
pub const VM_START: u8 = 90;
pub const VM_DEATH: u8 = 99;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JvmEvent {
    VmStart {
        thread: u64,
    },
    VmDeath,
    Breakpoint {
        request: i32,
        thread: u64,
        location: Location,
    },
    Step {
        request: i32,
        thread: u64,
        location: Location,
    },
    Exception {
        request: i32,
        thread: u64,
        location: Location,
    },
    ClassPrepare {
        request: i32,
        thread: u64,
        class: u64,
        signature: String,
    },
    Thread {
        started: bool,
        thread: u64,
    },
    ClassUnload,
}

/// A composite event's suspend policy and its events (those this client
/// asks for; reading stops at one it doesn't know).
pub fn parse(data: &[u8], sizes: IdSizes) -> Result<(u8, Vec<JvmEvent>), Short> {
    let mut reader = Reader::new(data, sizes);
    let policy = reader.u8()?;
    let count = reader.count()?;
    let mut events = Vec::with_capacity(count);
    for _ in 0..count {
        let kind = reader.u8()?;
        let request = reader.i32()?;
        let event = match kind {
            VM_START => JvmEvent::VmStart {
                thread: reader.object()?,
            },
            VM_DEATH => JvmEvent::VmDeath,
            BREAKPOINT => JvmEvent::Breakpoint {
                request,
                thread: reader.object()?,
                location: reader.location()?,
            },
            SINGLE_STEP => JvmEvent::Step {
                request,
                thread: reader.object()?,
                location: reader.location()?,
            },
            EXCEPTION => {
                let thread = reader.object()?;
                let location = reader.location()?;
                // The exception, and where it's caught.
                reader.value()?;
                reader.location()?;
                JvmEvent::Exception {
                    request,
                    thread,
                    location,
                }
            }
            THREAD_START | THREAD_DEATH => JvmEvent::Thread {
                started: kind == THREAD_START,
                thread: reader.object()?,
            },
            CLASS_PREPARE => {
                let thread = reader.object()?;
                let _tag = reader.u8()?;
                let class = reader.reference_type()?;
                let signature = reader.string()?;
                let _status = reader.i32()?;
                JvmEvent::ClassPrepare {
                    request,
                    thread,
                    class,
                    signature,
                }
            }
            CLASS_UNLOAD => {
                reader.string()?;
                JvmEvent::ClassUnload
            }
            _ => break,
        };
        events.push(event);
    }
    Ok((policy, events))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jdwp::wire::Writer;

    #[test]
    fn a_composite_event_is_read_whole() {
        let sizes = IdSizes::default();
        let location = Location {
            tag: 1,
            class: 10,
            method: 20,
            index: 4,
        };
        let mut writer = Writer::new(sizes);
        writer.u8(2).i32(3);
        // VM started, in thread 1.
        writer.u8(VM_START).i32(0).object(1);
        // A class loaded.
        writer
            .u8(CLASS_PREPARE)
            .i32(7)
            .object(1)
            .u8(1)
            .reference_type(10)
            .string("Lcom/example/MainKt;")
            .i32(7);
        // A breakpoint hit.
        writer.u8(BREAKPOINT).i32(8).object(1).location(&location);
        let (policy, events) = parse(&writer.bytes, sizes).unwrap();
        assert_eq!(policy, 2);
        assert_eq!(
            events,
            [
                JvmEvent::VmStart { thread: 1 },
                JvmEvent::ClassPrepare {
                    request: 7,
                    thread: 1,
                    class: 10,
                    signature: "Lcom/example/MainKt;".into()
                },
                JvmEvent::Breakpoint {
                    request: 8,
                    thread: 1,
                    location
                },
            ]
        );
    }
}
