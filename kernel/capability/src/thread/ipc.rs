use super::*;

impl<'a, H: Hardware> Scheduler<'a, H> {
    /// The running thread sends its message through the slot, which has this endpoint and label,
    /// and waits for the answer. If nobody can receive it, the call ends at once.
    pub fn call(
        &self,
        through: &'a Slot<'a>,
        endpoint: &'a Endpoint<'a>,
        label: usize,
        carries: Carries<'a>,
    ) -> Result<(), Error> {
        carries.check()?;
        let Some(caller) = self.running() else {
            return Ok(());
        };
        if endpoint.ways_to_receive.get() == 0 {
            return Err(Error::Gone);
        }
        caller.carries.set(carries);
        caller.urgent.set(false);
        while let Some(receiver) = endpoint.receivers.pop() {
            receiver.through.set(None);
            let Some(slot) = receiver.reply.take() else {
                unreachable!("it does not receive")
            };
            if (slot
                .expect_empty()
                .and_then(|_| receiver.carries.get().check()))
            .is_err()
            {
                self.wake(receiver, Err(Error::SlotInUse));
                continue;
            }
            Self::deliver(caller, label, receiver, slot);
            self.switch_to(receiver);
            return Ok(());
        }
        self.wait(caller, State::Calling, through, &endpoint.callers);
        self.next_turn();
        Ok(())
    }

    /// The running thread takes a message through the slot, which has this endpoint, or waits for
    /// one. The capability to answer goes into the slot `reply`, and one that comes with the message
    /// into `accept`. Signals come first, so that messages cannot keep a driver from its device.
    pub fn receive(
        &self,
        through: &'a Slot<'a>,
        endpoint: &'a Endpoint<'a>,
        reply: &'a Slot<'a>,
        accept: Option<&'a Slot<'a>>,
    ) -> Result<(), Error> {
        reply.expect_empty()?;
        let carries = Carries { give: None, accept };
        carries.check()?;
        if accept.is_some_and(|accept| core::ptr::eq(accept, reply)) {
            return Err(Error::BadArgument);
        }
        if !self.take_or_wait(through, endpoint, reply, carries) {
            self.next_turn();
        }
        Ok(())
    }

    /// The running thread answers `caller`, by the capability in this slot, which is used up.
    pub fn reply(
        &self,
        slot: &'a Slot<'a>,
        caller: &'a Thread<'a>,
        give: Option<&'a Slot<'a>>,
    ) -> Result<(), Error> {
        let carries = Carries { give, accept: None };
        carries.check()?;
        self.answer(slot, caller, carries);
        self.go_on_with_turn(caller);
        Ok(())
    }

    /// The same, and then `receive`.
    pub fn reply_and_receive(
        &self,
        slot: &'a Slot<'a>,
        caller: &'a Thread<'a>,
        through: &'a Slot<'a>,
        endpoint: &'a Endpoint<'a>,
        carries: Carries<'a>,
    ) -> Result<(), Error> {
        carries.check()?;
        self.answer(slot, caller, carries);
        let accept = Carries {
            give: None,
            ..carries
        };
        if self.take_or_wait(through, endpoint, slot, accept) {
            self.go_on_with_turn(caller);
        } else {
            // It would be the first anyway.
            self.switch_to(caller);
        }
        Ok(())
    }

    /// `Slot::delete`
    pub fn delete(&self, slot: &'a Slot<'a>) -> Result<(), Error> {
        let capability = slot.get().ok_or(Error::BadSlot)?;
        let was_last = slot.is_last();
        slot.delete()?;
        self.emptied(slot, capability, was_last);
        Ok(())
    }

    /// `Slot::revoke`
    pub fn revoke(&self, slot: &'a Slot<'a>, stop: impl Fn() -> bool) -> Result<bool, Error> {
        slot.revoke(stop, |slot, capability, was_last| {
            self.emptied(slot, capability, was_last)
        })
    }

    /// `Slot::move_to`
    pub fn move_slot(&self, from: &'a Slot<'a>, to: &'a Slot<'a>) -> Result<(), Error> {
        let capability = from.get();
        from.move_to(to)?;
        match capability {
            // Whoever waits for the answer still can get it, and a frame stays mapped.
            None
            | Some(Capability {
                object: Object::Reply(_) | Object::Frame(_),
                ..
            }) => {}
            Some(capability) => self.emptied(from, capability, false),
        }
        Ok(())
    }

    /// Ends the waits that needed what this slot had, and destroys the object if nothing else has
    /// a capability to it.
    fn emptied(&self, slot: &'a Slot<'a>, capability: Capability<'a>, was_last: bool) {
        match capability.object {
            Object::Endpoint(endpoint, _) => {
                if endpoint.ways_to_receive.get() == 0 {
                    while let Some(caller) = endpoint.callers.pop() {
                        self.wake(caller, Err(Error::Gone));
                    }
                }
                for queue in [&endpoint.callers, &endpoint.receivers] {
                    let mut next = queue.first.get();
                    while let Some(thread) = next {
                        // Before it goes into another queue.
                        next = thread.next.get();
                        if thread
                            .through
                            .get()
                            .is_some_and(|by| core::ptr::eq(by, slot))
                        {
                            queue.remove(thread);
                            self.wake(thread, Err(Error::Gone));
                        }
                    }
                }
            }
            Object::Reply(caller) => self.wake(caller, Err(Error::Gone)),
            Object::Frame(frame) => self.unmap(frame),
            Object::Notification(notification) => self.notification_emptied(slot, notification),
            Object::Irq(irq) => self.irq_emptied(slot, irq),
            _ => {}
        }
        if was_last {
            self.destroy(capability.object);
        }
    }

    /// Returns whether there was a message or a signal.
    fn take_or_wait(
        &self,
        through: &'a Slot<'a>,
        endpoint: &'a Endpoint<'a>,
        reply: &'a Slot<'a>,
        accept: Carries<'a>,
    ) -> bool {
        let Some(receiver) = self.running() else {
            return false;
        };
        if let Some(signals) = receiver.notification.get().and_then(Notification::take) {
            receiver.set_status(Error::Signalled as usize, signals);
            return true;
        }
        receiver.carries.set(accept);
        let caller = loop {
            let Some(caller) = endpoint.callers.pop() else {
                receiver.reply.set(Some(reply));
                self.wait(receiver, State::Receiving, through, &endpoint.receivers);
                return false;
            };
            // Somebody may have taken away what it gives. The message would make no sense without.
            match caller.carries.get().give.map(Slot::to_copy) {
                Some(Err(_)) => self.wake(caller, Err(Error::Gone)),
                _ => break caller,
            }
        };
        // It would not wait any more if its capability had gone.
        let through = caller.through.take().and_then(Slot::get);
        let Some(Object::Endpoint(_, label)) = through.map(|capability| capability.object) else {
            unreachable!("it waits through no endpoint")
        };
        Self::deliver(caller, label, receiver, reply);
        true
    }

    /// The slot is empty.
    fn deliver(caller: &'a Thread<'a>, label: usize, receiver: &'a Thread<'a>, slot: &'a Slot<'a>) {
        let capability = Capability {
            object: Object::Reply(caller),
            rights: right::SEND,
        };
        let created = slot.create(capability);
        debug_assert!(created.is_ok());
        caller.send_message(receiver);
        let carries = caller.carries.get();
        carries.give_to(receiver.carries.replace(Carries::NOTHING));
        caller.carries.set(Carries {
            give: None,
            ..carries
        });
        receiver.context.registers[LABEL].set(label);
        caller.state.set(State::AwaitingReply);
        caller.calls.set(caller.calls.get() + 1);
        receiver.serve(caller);
    }

    pub(super) fn answer(&self, slot: &'a Slot<'a>, caller: &'a Thread<'a>, carries: Carries<'a>) {
        if let Some(thread) = self.running() {
            thread.send_message(caller);
        }
        carries.give_to(caller.carries.replace(Carries::NOTHING));
        // Not that of this type, which would take the answer for lost.
        let deleted = slot.delete();
        debug_assert!(deleted.is_ok());
    }

    pub(super) fn wait(
        &self,
        thread: &'a Thread<'a>,
        state: State,
        through: &'a Slot<'a>,
        queue: &Queue<'a>,
    ) {
        thread.state.set(state);
        thread.urgent.set(false);
        thread.through.set(Some(through));
        queue.push(thread);
    }

    /// Of one that waited, and is in no queue any more.
    pub(super) fn wake(&self, thread: &'a Thread<'a>, result: Result<usize, Error>) {
        thread.set_result(result);
        self.end_wait(thread);
    }

    pub(super) fn end_wait(&self, thread: &'a Thread<'a>) {
        thread.forget_wait();
        self.make_ready(thread);
    }
}
