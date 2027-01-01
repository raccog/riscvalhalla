use super::*;

impl NetServer {
    fn session_index(&self, port: u16) -> Option<usize> {
        self.sessions
            .iter()
            .position(|slot| slot.is_some_and(|s| s.port == port))
    }

    fn insert_session(&mut self, session: Session) -> bool {
        if let Some(slot) = self.sessions.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(session);
            true
        } else {
            false
        }
    }

    pub(super) fn expire_idle(&mut self, stack: &mut Stack, now: u64) {
        for slot in &mut self.sessions {
            if let Some(session) = *slot
                && now >= session.idle_at
            {
                stack.close(session.conn);
                *slot = None;
                self.dirty = true;
            }
        }
    }

    pub(super) fn next_deadline(&self, stack_next: Option<u64>) -> Option<u64> {
        let idle = self
            .sessions
            .iter()
            .flatten()
            .map(|session| session.idle_at)
            .min();
        match (stack_next, idle) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn has_waiting(&self, port: u16, kind_index: usize) -> bool {
        self.waiting
            .iter()
            .flatten()
            .any(|(req, _)| req.port() == port && req.kind_index() == kind_index)
    }

    /// Of the requests that programs have for ports, clients, connections, UDP sockets, and DNS.
    pub(super) fn answer_program(
        &mut self,
        stack: &mut Stack,
        message: Message,
        by: usize,
        now: u64,
    ) {
        let answer = self.ports.answer(stack, message, by, GIVEN, now);
        self.more_follows = answer.more_follows;
        let Some(new) = answer.gives else {
            let _ = reply(REPLY, answer.message);
            return;
        };
        let given = label(NEW, slot::NETWORK_ENDPOINT, right::SEND, new)
            .and_then(|_| reply_with(REPLY, answer.message, NEW));
        if given.is_err() {
            // Who asked has ended meanwhile.
            let _ = self.ports.close(stack, new, true);
        }
        // The one that was given stays.
        let _ = delete(NEW);
    }

    /// Handles an incoming message. Returns `Some(answer)` to reply immediately, or `None` if the
    /// reply capability was parked in `self.waiting`.
    pub(super) fn request(
        &mut self,
        stack: &mut Stack,
        [request, rest @ ..]: Message,
        label: usize,
        now: u64,
    ) -> Option<Message> {
        match (request % 256, request / 256) {
            (console::LABEL, 0) => Some(number(label)),
            (network::ADDRESS, 0) => {
                let address = stack.address().map_or(0, u32::from_be_bytes);
                Some(number(address as usize))
            }
            (network::COUNTERS, 0) => Some(ask_driver(ethernet::COUNTERS)),
            (network::MAC, 0) => Some(ask_driver(ethernet::ADDRESS)),
            // Only in the kernels that test, as anybody can ask for it.
            (network::FAULT, 0) if option_env!("SCENARIO").is_some() => {
                // SAFETY: there is nothing, so this traps, which is what it is for.
                Some([unsafe { core::ptr::read_volatile(core::ptr::without_provenance(8)) }; 5])
            }
            (console::CLOSE, 0) => {
                let Some(port) = port_from_label(label) else {
                    return Some(number(0));
                };
                if let Some(idx) = self.session_index(port) {
                    let session = self.sessions[idx].take().unwrap();
                    stack.close(session.conn);
                    self.dirty = true;
                }
                Some(number(1))
            }
            (console::ACCEPT, 0) => {
                let Some(port) = port_from_label(label) else {
                    return Some(number(0));
                };
                if !stack.listen(port) {
                    return Some(number(0));
                }
                let mut pending = Pending::Accept { port };
                if !self.has_waiting(port, pending.kind_index())
                    && let Some(answer) = self.try_pending(stack, &mut pending, now)
                {
                    return Some(answer);
                }
                self.park(pending)
            }
            (console::READ, 0) => {
                let Some(port) = port_from_label(label) else {
                    return Some(number(0));
                };
                let mut pending = Pending::Read { port };
                if !self.has_waiting(port, pending.kind_index())
                    && let Some(answer) = self.try_pending(stack, &mut pending, now)
                {
                    return Some(answer);
                }
                self.park(pending)
            }
            (console::PRINT, count @ 1..=console::MOST) => {
                let Some(port) = port_from_label(label) else {
                    return Some(number(0));
                };
                let mut pending = Pending::Print {
                    port,
                    data: bytes(rest),
                    count,
                    sent: 0,
                };
                if !self.has_waiting(port, pending.kind_index())
                    && let Some(answer) = self.try_pending(stack, &mut pending, now)
                {
                    return Some(answer);
                }
                self.park(pending)
            }
            // One program can be told of news, and this is its port.
            (console::ACCEPT_NOW, 0) if label == network::SSH_PORT => {
                let port = label as u16;
                let accepted = stack.listen(port)
                    && self.session_index(port).is_none()
                    && self.accept(stack, port, now) == Some(true);
                self.refused.accept = !accepted;
                Some(number(accepted.into()))
            }
            (console::READ_NOW, 0) if label == network::SSH_PORT => {
                let answer = self.read(stack, label as u16, now);
                self.refused.read = answer.is_none();
                let has_more = answer.is_some_and(|[count, ..]| count == console::MOST)
                    && self
                        .session_index(label as u16)
                        .is_some_and(|idx| stack.can_read(self.sessions[idx].unwrap().conn));
                if has_more && self.read_burst < 31 {
                    self.read_burst += 1;
                    self.more_follows = true;
                } else {
                    self.read_burst = 0;
                }
                Some(match answer {
                    None => number(0),
                    Some([0, ..]) => number(console::ENDED),
                    Some(answer) => answer,
                })
            }
            (kind @ (console::PRINT_NOW | console::PRINT_PART), count @ 1..=console::MOST)
                if label == network::SSH_PORT =>
            {
                let wrote = self.write(stack, label as u16, &bytes(rest)[..count]);
                self.more_follows = kind == console::PRINT_PART && wrote == Some(count);
                self.refused.print = wrote.is_some_and(|wrote| wrote < count);
                Some(number(wrote.unwrap_or(console::ENDED)))
            }
            (console::READ_BUFFER, 0) if label == network::SSH_PORT => {
                let max = rest[0].min(console::BUFFER);
                if max == 0 || !self.ensure_ssh_buffer() {
                    return Some(number(0));
                }
                let Some(idx) = self.session_index(label as u16) else {
                    return Some(number(console::ENDED_BUFFER));
                };
                let conn = self.sessions[idx].unwrap().conn;
                // SAFETY: mapped READ|WRITE at `SSH_NET_VA`, and `ssh-server` waits for our reply.
                let buf = unsafe { core::slice::from_raw_parts_mut(SSH_NET_VA as *mut u8, max) };
                match stack.read(conn, buf) {
                    None => {
                        self.refused.read = true;
                        Some(number(0))
                    }
                    Some(0) => Some(number(console::ENDED_BUFFER)),
                    Some(count) => {
                        self.sessions[idx].as_mut().unwrap().idle_at =
                            now.saturating_add(IDLE_TIMEOUT_US);
                        self.dirty = true;
                        self.refused.read = false;
                        Some(number(count))
                    }
                }
            }
            (console::PRINT_BUFFER, 0) if label == network::SSH_PORT => {
                let count = rest[0].min(console::BUFFER);
                if count == 0 || !self.ensure_ssh_buffer() {
                    return Some(number(0));
                }
                // SAFETY: mapped READ|WRITE at `SSH_NET_VA`, and `ssh-server` waits for our reply.
                let buf = unsafe { core::slice::from_raw_parts(SSH_NET_VA as *const u8, count) };
                let wrote = self.write(stack, label as u16, buf);
                self.more_follows = rest[1] != 0 && wrote == Some(count);
                self.refused.print = wrote.is_some_and(|wrote| wrote < count);
                Some(number(wrote.unwrap_or(console::ENDED_BUFFER)))
            }
            _ => Some(number(0)),
        }
    }

    fn ensure_ssh_buffer(&mut self) -> bool {
        if !self.ssh_buffer {
            self.ssh_buffer =
                map(slot::SSH_NET_BUFFER, SSH_NET_VA, right::READ | right::WRITE).is_ok();
        }
        self.ssh_buffer
    }

    /// Signals once for all that is not refused any more.
    pub(super) fn tell_ssh_server(&mut self, stack: &Stack) {
        const PORT: u16 = network::SSH_PORT as u16;
        let session = self.session_index(PORT).and_then(|at| self.sessions[at]);
        // Whoever has no connection any more is to hear of that too.
        let (can_read, can_print) = session.map_or((true, true), |session| {
            let conn = session.conn;
            let lost = !stack.can_write(conn);
            (stack.can_read(conn), stack.has_room(conn) || lost)
        });
        let refused = &mut self.refused;
        let news = (refused.accept && session.is_none() && stack.is_waiting(PORT))
            || (refused.read && can_read)
            || (refused.print && can_print);
        if news {
            *refused = Refused::default();
            let _ = signal(slot::SSH_NOTIFICATION, network::SSH_NEWS);
        }
    }

    /// None if nobody has come, and false if there is no room for one who has.
    fn accept(&mut self, stack: &mut Stack, port: u16, now: u64) -> Option<bool> {
        let conn = stack.accept(port)?;
        let has_room = self.insert_session(Session {
            port,
            conn,
            idle_at: now.saturating_add(IDLE_TIMEOUT_US),
        });
        if !has_room {
            stack.close(conn);
            self.dirty = true;
        }
        Some(has_room)
    }

    /// The answer to `READ`, or None if nothing has come yet.
    fn read(&mut self, stack: &mut Stack, port: u16, now: u64) -> Option<Message> {
        let Some(idx) = self.session_index(port) else {
            return Some(number(0));
        };
        let conn = self.sessions[idx].unwrap().conn;
        let mut buf = [0u8; console::MOST];
        let count = stack.read(conn, &mut buf)?;
        if count == 0 {
            return Some(number(0));
        }
        self.sessions[idx].as_mut().unwrap().idle_at = now.saturating_add(IDLE_TIMEOUT_US);
        self.dirty = true;
        let [a, b, c, d] = words(&buf);
        Some([count, a, b, c, d])
    }

    /// How many bytes there was room for, or None if the connection has ended.
    fn write(&mut self, stack: &mut Stack, port: u16, data: &[u8]) -> Option<usize> {
        let conn = self.sessions[self.session_index(port)?].unwrap().conn;
        if !stack.can_write(conn) {
            return None;
        }
        let wrote = stack.write(conn, data);
        self.dirty |= wrote > 0;
        Some(wrote)
    }

    fn park(&mut self, pending: Pending) -> Option<Message> {
        let Some(place) = self.waiting.iter().position(Option::is_none) else {
            return Some(number(0));
        };
        let in_use = |slot: &usize| self.waiting.iter().flatten().any(|(_, by)| by == slot);
        let Some(slot) = (WAITING..WAITING + MOST_WAITING).find(|slot| !in_use(slot)) else {
            return Some(number(0));
        };
        if move_slot(slot, REPLY).is_err() {
            return Some(number(0));
        }
        self.waiting[place] = Some((pending, slot));
        None
    }

    /// Tries to advance or complete a single request. Returns `Some(answer)` when ready to reply.
    fn try_pending(
        &mut self,
        stack: &mut Stack,
        pending: &mut Pending,
        now: u64,
    ) -> Option<Message> {
        match pending {
            Pending::Accept { port } => {
                let port = *port;
                if self.session_index(port).is_some() {
                    return None;
                }
                // `nc` echoes locally, so the shell does not echo back.
                let has_room = self.accept(stack, port, now)?;
                Some(number(if has_room { console::SHOWS_ITSELF } else { 0 }))
            }
            Pending::Read { port } => self.read(stack, *port, now),
            Pending::Print {
                port,
                data,
                count,
                sent,
            } => {
                let Some(wrote) = self.write(stack, *port, &data[*sent..*count]) else {
                    return Some(number(0));
                };
                *sent += wrote;
                if *sent == *count {
                    Some(number(*count))
                } else {
                    None
                }
            }
        }
    }

    pub(super) fn serve_waiting(&mut self, stack: &mut Stack, now: u64) {
        let mut kept = [None; MOST_WAITING];
        let mut kept_len = 0;
        // Track (port, kind) pairs that are blocked so later queued requests on the same port keep
        // their FIFO order.
        let mut blocked: [(u16, usize); MOST_WAITING] = [(0, 0); MOST_WAITING];
        let mut blocked_len = 0;

        for (mut pending, slot) in core::mem::replace(&mut self.waiting, [None; MOST_WAITING])
            .into_iter()
            .flatten()
        {
            let key = (pending.port(), pending.kind_index());
            let is_blocked = blocked[..blocked_len].contains(&key);
            if !is_blocked && let Some(answer) = self.try_pending(stack, &mut pending, now) {
                let _ = reply(slot, answer);
                continue;
            }
            if !is_blocked {
                blocked[blocked_len] = key;
                blocked_len += 1;
            }
            kept[kept_len] = Some((pending, slot));
            kept_len += 1;
        }
        self.waiting = kept;
    }
}
