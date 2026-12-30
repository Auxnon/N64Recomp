//! Message queues (`mesgqueue.cpp`): `osCreateMesgQueue`, `osSendMesg`, `osJamMesg`,
//! `osRecvMesg`, and the queue of messages host threads send.

use std::time::Duration;

use recomp_abi::GuestMemory;

use crate::sync::BlockingQueue;

use super::{Host, OS_MESG_BLOCK, Ptr, Scheduler, Wait, field};

/// Guest offsets of `OSMesgQueue` fields.
mod queue {
    pub const BLOCKED_ON_RECV: i64 = 0x00;
    pub const BLOCKED_ON_SEND: i64 = 0x04;
    pub const VALID_COUNT: i64 = 0x08;
    pub const FIRST: i64 = 0x0C;
    pub const MSG_COUNT: i64 = 0x10;
    pub const MSG: i64 = 0x14;
}

#[derive(Clone, Copy, Debug)]
pub struct Queued {
    mq: Ptr,
    msg: i32,
    jam: bool,
}

/// Messages sent from host threads (VI, timers, the RSP), delivered by the next game thread
/// that sends or receives (moodycamel's `BlockingConcurrentQueue` in the C++).
pub type ExternalMessages = BlockingQueue<Queued>;

fn read(mem: &GuestMemory, mq: Ptr, offset: i64) -> i32 {
    mem.read_i32(field(mq, offset))
}

fn write(mem: &GuestMemory, mq: Ptr, offset: i64, value: i32) {
    mem.write_u32(field(mq, offset), value as u32);
}

/// The address of message slot `index` in the queue's buffer.
fn slot(mem: &GuestMemory, mq: Ptr, index: i32) -> u64 {
    let buffer = read(mem, mq, queue::MSG);
    field(buffer, i64::from(index) * 4)
}

fn is_full(mem: &GuestMemory, mq: Ptr) -> bool {
    read(mem, mq, queue::VALID_COUNT) >= read(mem, mq, queue::MSG_COUNT)
}

fn is_empty(mem: &GuestMemory, mq: Ptr) -> bool {
    read(mem, mq, queue::VALID_COUNT) == 0
}

/// `osCreateMesgQueue(mq, msg, count)`.
pub fn create_mesg_queue(mem: &GuestMemory, mq: Ptr, msg: Ptr, count: i32) {
    write(mem, mq, queue::BLOCKED_ON_RECV, 0);
    write(mem, mq, queue::BLOCKED_ON_SEND, 0);
    write(mem, mq, queue::MSG_COUNT, count);
    write(mem, mq, queue::MSG, msg);
    write(mem, mq, queue::VALID_COUNT, 0);
    write(mem, mq, queue::FIRST, 0);
}

impl<H: Host> Scheduler<H> {
    /// Queues a message as a host thread does, from an event running on a game thread
    /// (lockstep mode).
    pub fn post(&self, mq: Ptr, msg: i32) {
        self.external.push(Queued {
            mq,
            msg,
            jam: false,
        });
    }

    /// Whether messages wait to be delivered.
    pub fn has_external_messages(&self) -> bool {
        !self.external.is_empty()
    }

    /// Delivers every message host threads have sent so far.
    pub(super) fn dequeue_external_messages(&self, mem: &GuestMemory) {
        if let Some(events) = self.host.events() {
            events.run_due(mem);
        }
        while let Some(m) = self.external.try_pop() {
            self.do_send(mem, m.mq, m.msg, m.jam, false);
        }
    }

    /// `ultramodern::wait_for_external_message`: waits for one message from a host thread and
    /// delivers it.
    pub fn wait_for_external_message(&self, mem: &GuestMemory) {
        let m = match self.host.events() {
            None => self.external.pop(),
            Some(events) => loop {
                if let Some(m) = self.external.try_pop() {
                    break m;
                }
                events.run_next(mem);
            },
        };
        self.do_send(mem, m.mq, m.msg, m.jam, false);
    }

    /// `ultramodern::wait_for_external_message_timed`: as above, waiting at most `millis` ms.
    pub fn wait_for_external_message_timed(&self, mem: &GuestMemory, millis: u32) {
        let m = match self.host.events() {
            None => self
                .external
                .pop_timeout(Duration::from_millis(millis.into())),
            Some(events) => {
                let since = events.now();
                loop {
                    if let Some(m) = self.external.try_pop() {
                        break Some(m);
                    }
                    if !events.run_next_within(mem, since, millis) {
                        break None;
                    }
                }
            }
        };
        if let Some(m) = m {
            self.do_send(mem, m.mq, m.msg, m.jam, false);
        }
    }

    fn do_send(&self, mem: &GuestMemory, mq: Ptr, msg: i32, jam: bool, block: bool) -> bool {
        if !block {
            if is_full(mem, mq) {
                return false;
            }
        } else {
            while is_full(mem, mq) {
                let this = self.host.this_thread();
                self.thread_queue_insert(mem, field(mq, queue::BLOCKED_ON_SEND) as Ptr, this);
                self.waits(mem, Wait::Send(mq));
                self.host.run_next_thread_and_wait(self, mem);
            }
        }

        let count = read(mem, mq, queue::MSG_COUNT);
        let first = read(mem, mq, queue::FIRST);
        let valid = read(mem, mq, queue::VALID_COUNT);
        if jam {
            // Jams go in front of the first message.
            let first = first.wrapping_add(count).wrapping_sub(1) % count;
            write(mem, mq, queue::FIRST, first);
            mem.write_u32(slot(mem, mq, first), msg as u32);
        } else {
            let last = first.wrapping_add(valid) % count;
            mem.write_u32(slot(mem, mq, last), msg as u32);
        }
        write(mem, mq, queue::VALID_COUNT, valid.wrapping_add(1));

        let blocked = field(mq, queue::BLOCKED_ON_RECV) as Ptr;
        if !self.thread_queue_empty(mem, blocked) {
            let t = self.thread_queue_pop(mem, blocked);
            self.schedule_running_thread(mem, t);
        }
        true
    }

    fn do_recv(&self, mem: &GuestMemory, mq: Ptr, msg: Ptr, block: bool) -> bool {
        if !block {
            if is_empty(mem, mq) {
                return false;
            }
        } else {
            while is_empty(mem, mq) {
                let this = self.host.this_thread();
                self.thread_queue_insert(mem, field(mq, queue::BLOCKED_ON_RECV) as Ptr, this);
                self.waits(mem, Wait::Receive(mq, msg));
                self.host.run_next_thread_and_wait(self, mem);
            }
        }

        let first = read(mem, mq, queue::FIRST);
        if msg != 0 {
            let value = mem.read_u32(slot(mem, mq, first));
            mem.write_u32(field(msg, 0), value);
        }
        let count = read(mem, mq, queue::MSG_COUNT);
        write(mem, mq, queue::FIRST, first.wrapping_add(1) % count);
        let valid = read(mem, mq, queue::VALID_COUNT);
        write(mem, mq, queue::VALID_COUNT, valid.wrapping_sub(1));

        let blocked = field(mq, queue::BLOCKED_ON_SEND) as Ptr;
        if !self.thread_queue_empty(mem, blocked) {
            let t = self.thread_queue_pop(mem, blocked);
            self.schedule_running_thread(mem, t);
        }
        true
    }

    fn send(&self, mem: &GuestMemory, mq: Ptr, msg: i32, jam: bool, flags: i32) -> i32 {
        // Host threads queue the message for the game threads to deliver.
        if !self.host.is_game_thread() {
            self.external.push(Queued { mq, msg, jam });
            return 0;
        }
        self.dequeue_external_messages(mem);
        let sent = self.do_send(mem, mq, msg, jam, flags == OS_MESG_BLOCK);
        self.check_running_queue(mem);
        if sent { 0 } else { -1 }
    }

    /// `osSendMesg(mq, msg, flags)`: 0 if sent (or queued from a host thread), -1 if the
    /// queue was full and `flags` isn't `OS_MESG_BLOCK`.
    pub fn send_mesg(&self, mem: &GuestMemory, mq: Ptr, msg: i32, flags: i32) -> i32 {
        self.send(mem, mq, msg, false, flags)
    }

    /// `osJamMesg(mq, msg, flags)`: as [`Self::send_mesg`], at the front of the queue.
    pub fn jam_mesg(&self, mem: &GuestMemory, mq: Ptr, msg: i32, flags: i32) -> i32 {
        self.send(mem, mq, msg, true, flags)
    }

    /// `osRecvMesg(mq, msg, flags)`: 0 if a message was received (into `*msg` unless `msg` is
    /// null), -1 if the queue was empty and `flags` isn't `OS_MESG_BLOCK`. Game threads only.
    pub fn recv_mesg(&self, mem: &GuestMemory, mq: Ptr, msg: Ptr, flags: i32) -> i32 {
        self.dequeue_external_messages(mem);
        let received = self.do_recv(mem, mq, msg, flags == OS_MESG_BLOCK);
        self.check_running_queue(mem);
        if received { 0 } else { -1 }
    }
}
