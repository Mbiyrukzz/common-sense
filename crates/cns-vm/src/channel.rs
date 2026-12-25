//! Channels: queues that hand values from one task to another.
//!
//! This is the only thing that tasks share. All references to a channel see it
//! change, unlike with lists and maps.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use cns_bytecode::{Files, Reg};

use crate::TrapKind;
use crate::heap::{Given, Meter, OBJECT, SLOT, Slot, give, release};
use crate::schedule::TaskId;
use crate::word::Word;

#[derive(Debug)]
pub struct Channel {
    /// How many values there is room for. At least 1.
    size: usize,
    /// How many words and objects each value consists of.
    width: Files<usize>,
    state: RefCell<State>,
    meter: Rc<Meter>,
}

#[derive(Debug, Default)]
struct State {
    /// The values, one after another.
    words: VecDeque<Word>,
    objects: VecDeque<Slot>,
    len: usize,
    /// How many values were paid for. Grows up to `size` when they are needed.
    reserved: usize,
    closed: bool,
    /// The tasks that wait for this channel, in the order in which they came. If it
    /// is empty, all of them want to receive, and if it is full, to send.
    /// Otherwise there are none. Can still name tasks that were cancelled.
    waiting: VecDeque<TaskId>,
    /// How many of these to allow before looking for cancelled ones.
    most_waiting: usize,
}

/// What a channel takes up besides its values.
const CHANNEL: usize = OBJECT + size_of::<Channel>();

impl Channel {
    pub fn new(size: usize, width: Files<usize>, meter: &Rc<Meter>) -> Result<Self, TrapKind> {
        meter.charge(CHANNEL)?;
        Ok(Channel {
            size,
            width,
            state: RefCell::default(),
            meter: Rc::clone(meter),
        })
    }

    pub fn width(&self) -> Files<usize> {
        self.width
    }

    pub fn close(&self) {
        self.state.borrow_mut().closed = true;
    }

    pub fn is_closed(&self) -> bool {
        self.state.borrow().closed
    }

    pub fn is_empty(&self) -> bool {
        self.state.borrow().len == 0
    }

    pub fn is_full(&self) -> bool {
        self.state.borrow().len == self.size
    }

    /// Adds a value at the end. There has to be room for it.
    pub fn push(&self, given: Given) -> Result<(), TrapKind> {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        if state.len == state.reserved {
            let wanted = (2 * state.reserved).clamp(1, self.size);
            let more = wanted - state.reserved;
            self.meter.charge(more * self.width.total() * SLOT)?;
            state.words.reserve_exact(more * self.width.words);
            state.objects.reserve_exact(more * self.width.objects);
            state.reserved = wanted;
        }
        let (words, objects) = given.regs.split_at(self.width.words);
        let words = words.iter().map(|reg| given.words[reg.w()]);
        state.words.extend(words);
        let objects = objects.iter().map(|reg| give(&mut given.objects[reg.o()]));
        state.objects.extend(objects);
        state.len += 1;
        Ok(())
    }

    /// Moves the first value to the registers `to`. There has to be one.
    pub fn pop(&self, words: &mut [Word], objects: &mut [Slot], to: &[Reg]) {
        let mut state = self.state.borrow_mut();
        state.len -= 1;
        let (to_words, to_objects) = to.split_at(self.width.words);
        for (reg, word) in to_words.iter().zip(state.words.drain(..self.width.words)) {
            words[reg.w()] = word;
        }
        let given = state.objects.drain(..self.width.objects);
        for (reg, object) in to_objects.iter().zip(given) {
            objects[reg.o()] = object;
        }
    }

    /// Notes that a task waits for this channel.
    pub fn add_waiting(&self, id: TaskId, is_there: impl Fn(TaskId) -> bool) {
        let mut state = self.state.borrow_mut();
        if state.waiting.len() >= state.most_waiting {
            // Keeps those that were cancelled from piling up.
            state.waiting.retain(|&id| is_there(id));
            state.most_waiting = 2 * state.waiting.len() + 4;
        }
        state.waiting.push_back(id);
    }

    /// The task that has waited longest. It no longer counts as waiting.
    pub fn next_waiting(&self) -> Option<TaskId> {
        self.state.borrow_mut().waiting.pop_front()
    }

    /// Takes the objects of all values that nobody has received.
    pub fn take_objects(&mut self) -> impl Iterator<Item = Slot> + use<> {
        std::mem::take(&mut self.state.get_mut().objects).into_iter()
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        let reserved = self.state.get_mut().reserved;
        self.meter
            .refund(CHANNEL + reserved * self.width.total() * SLOT);
        release(self.take_objects().collect());
    }
}
