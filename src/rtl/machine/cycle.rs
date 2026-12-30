use super::*;

/// Makes an access on the bus. Returns what a load reads, or None if it fails.
fn access(system: &mut Hart, request: &DataRequest) -> Option<u64> {
    let first = request.bytes.trailing_zeros() as u64;
    let len = request.bytes.count_ones() as u64;
    let bus = &mut system.bus;
    // No bytes means only to ask whether the address can be written.
    if len == 0 {
        return bus.contains(request.addr, 1).then_some(0);
    }
    let mut rdata = 0;
    let mut error = false;
    let mut offset = first;
    while offset < first + len {
        // A whole load or store goes to a device as one access, even if
        // misaligned, as in the simulator. Part of one that crosses a
        // doubleword goes in aligned pieces.
        let mut chunk = len;
        if !len.is_power_of_two() {
            chunk = 1 << offset.trailing_zeros().min(3);
            while offset + chunk > first + len {
                chunk /= 2;
            }
        }
        let addr = request.addr + offset;
        if request.write {
            let data = request.data >> (8 * offset);
            error |= bus.write(addr, chunk, data, Access::Store).is_err();
        } else {
            match bus.read(addr, chunk, Access::Load) {
                Ok(data) => rdata |= data << (8 * offset),
                Err(_) => error = true,
            }
        }
        offset += chunk;
    }
    (!error).then_some(rdata)
}

/// Reads a doubleword of code, or None where there is none.
fn fetch(system: &Hart, addr: u64) -> Option<u64> {
    let (low, high) = (system.bus.fetch(addr), system.bus.fetch(addr + 4));
    if low.is_err() && high.is_err() {
        return None;
    }
    Some(low.unwrap_or(0) as u64 | (high.unwrap_or(0) as u64) << 32)
}

fn byte_mask(bytes: u8) -> u64 {
    (0..8)
        .filter(|i| bytes >> i & 1 != 0)
        .fold(0, |mask, i| mask | 0xff << (8 * i))
}

impl Machine {
    /// Makes an access to RAM, with a note of the code that it changes.
    fn access(&mut self, request: &DataRequest) -> Option<u64> {
        #[cfg(feature = "probe")]
        self.keep_old(request);
        if self.check_code && request.write && request.bytes != 0 {
            let line = request.addr & !63;
            if self.harts.iter().any(|h| h.history.lines.contains(&line))
                && let Some(old) = fetch(&self.system, request.addr)
            {
                for hart in &mut self.harts {
                    if hart.history.lines.contains(&line) {
                        let values = hart.history.old.entry(request.addr).or_default();
                        if !values.contains(&old) {
                            values.push(old);
                        }
                    }
                }
            }
        }
        access(&mut self.system, request)
    }

    /// Answers a core that has no caches.
    fn drive_bare(&mut self, hart: usize) {
        // An access is made when it is answered, not when it is asked for. The
        // instruction then retires at the end of this same cycle, before the
        // next one's access, so each finds its own in the device log.
        let old_enough = |at: u64| self.cycles - at >= self.latency;
        let fetch_due = self.harts[hart]
            .fetches
            .front()
            .is_some_and(|f| old_enough(f.at));
        let data_due = self.harts[hart]
            .data_request
            .is_some_and(|r| old_enough(r.at));
        let imem_answers = fetch_due && !self.stalls();
        if imem_answers {
            let data = fetch(&self.system, self.harts[hart].fetches[0].addr);
            let inputs = &mut self.model.harts_in[hart];
            inputs.imem_resp_err = data.is_none();
            inputs.imem_resp_rdata = data.unwrap_or(0);
        }
        let dmem_answers = data_due && !self.stalls();
        if dmem_answers {
            let request = self.harts[hart].data_request.unwrap();
            let data = self.access(&request);
            self.log_device_accesses();
            let inputs = &mut self.model.harts_in[hart];
            inputs.dmem_resp_err = data.is_none();
            inputs.dmem_resp_rdata = data.unwrap_or(0);
        }
        let (imem_ready, dmem_ready) = (!self.stalls(), !self.stalls());
        let inputs = &mut self.model.harts_in[hart];
        inputs.imem_resp_valid = imem_answers;
        inputs.dmem_resp_valid = dmem_answers;
        inputs.imem_req_ready = imem_ready;
        inputs.dmem_req_ready = dmem_ready;
    }

    /// Answers the caches.
    fn drive_memory(&mut self) {
        let stall = self.stalls();
        let memory = self.memory.as_mut().unwrap();
        memory.drive(&mut self.model.inputs, stall);

        let ready = self.io_request.is_none() && !self.stalls();
        let answers = self.io_request.is_some() && !self.stalls();
        self.model.inputs.io_req_ready = ready;
        self.model.inputs.io_resp_valid = answers;
        if answers {
            let (request, is_fetch) = self.io_request.take().unwrap();
            let data = if is_fetch {
                fetch(&self.system, request.addr)
            } else {
                self.io_accesses += 1;
                #[cfg(feature = "probe")]
                self.keep_old(&request);
                let data = access(&mut self.system, &request);
                self.log_device_accesses();
                data
            };
            self.model.inputs.io_resp_err = data.is_none();
            self.model.inputs.io_resp_rdata = data.unwrap_or(0);
        }
    }

    fn log_device_accesses(&mut self) {
        if let Some(log) = &mut self.system.bus.device_log {
            self.io_log.append(&mut log.io);
        }
    }

    pub fn cycle(&mut self) -> Result<(), String> {
        self.cycles += 1;
        self.stores.clear();
        for (state, out) in self.harts.iter_mut().zip(&self.model.harts_out) {
            if out.retire_valid {
                state.made.clear();
                state.device_accesses.clear();
            }
        }
        if self.mode == Mode::Bare {
            for hart in 0..self.harts.len() {
                self.drive_bare(hart);
            }
        } else {
            self.drive_memory();
        }

        if self.cycles.is_multiple_of(CYCLES_PER_TICK) {
            self.system.bus.tick();
            self.mtime += 1;
        }
        let state = self.system.bus.poll_irqs();
        self.mtime = state.mtime.unwrap_or(self.mtime);
        for (hart, inputs) in self.model.harts_in.iter_mut().enumerate() {
            let lines = match hart {
                0 => state.mip,
                _ => self.system.bus.hart_lines(hart),
            };
            inputs.irq_msi = lines & MIP_MSIP != 0;
            inputs.irq_mti = lines & MIP_MTIP != 0;
            inputs.irq_mei = lines & MIP_MEIP != 0;
            inputs.irq_sei = lines & MIP_SEIP != 0;
        }
        self.model.inputs.mtime = self.mtime;
        self.model.cycle();

        if let Some(memory) = &mut self.memory {
            let (inputs, outputs) = (&self.model.inputs, &self.model.outputs);
            memory.update(inputs, outputs)?;
            if outputs.io_req_valid && inputs.io_req_ready {
                let request = DataRequest {
                    write: outputs.io_req_we,
                    op: DMEM_PLAIN,
                    addr: outputs.io_req_addr,
                    bytes: outputs.io_req_be,
                    data: outputs.io_req_wdata,
                    at: self.cycles,
                };
                self.io_request = Some((request, outputs.io_req_fetch));
            }
        }
        // Stores first, for a load that another hart makes in the same cycle must
        // not have been able to see the line at all.
        for write in [true, false] {
            for hart in 0..self.harts.len() {
                self.watch_data_answer(hart, write)
                    .map_err(|e| format!("hart {hart}, cycle {}: {e}", self.cycles))?;
            }
        }
        for hart in 0..self.harts.len() {
            self.watch_fetches(hart)
                .map_err(|e| format!("hart {hart}, cycle {}: {e}", self.cycles))?;
            self.watch_data_request(hart);
            self.harts[hart].asleep += self.model.harts_out[hart].sleeping as u64;
        }
        Ok(())
    }

    /// Checks the answer to a load, or makes the store in RAM as programs see it.
    fn watch_data_answer(&mut self, hart: usize, write: bool) -> Result<(), String> {
        let bus = self.model.harts_out[hart];
        let state = &mut self.harts[hart];
        if write {
            state.answered = None;
        }
        let is_turn = state.data_request.is_none_or(|r| r.write == write);
        if !bus.dmem_resp_valid || state.answered.is_some() || !is_turn {
            return Ok(());
        }
        let request = state
            .data_request
            .take()
            .ok_or("a data answer to no request")?;
        let response = DataResponse {
            data: bus.dmem_resp_rdata,
            error: bus.dmem_resp_err,
            sc_fail: bus.dmem_resp_sc_fail,
            walk: bus.dmem_resp_walk,
            tag: bus.dmem_resp_tag,
        };
        state.answered = Some((request, response));
        if self.mode != Mode::Driven {
            self.note(hart, request, response)?;
        }
        if self.mode == Mode::Bare || !is_cacheable(request.addr) {
            return Ok(());
        }
        let mut made = request;
        if request.op == DMEM_SC && response.sc_fail {
            made.bytes = 0;
        }
        let expected = self.access(&made);
        if expected.is_none() != response.error {
            return Err(format!("wrong error answer {response:x?} to {request:x?}"));
        }
        let mask = byte_mask(request.bytes);
        if let (false, Some(expected)) = (request.write, expected)
            && (expected ^ response.data) & mask != 0
        {
            return Err(format!(
                "a load got {:#x}, but the last store left {expected:#x}: {request:x?}",
                response.data & mask
            ));
        }
        Ok(())
    }

    /// Keeps what a lockstep check of the hart, and of the others, will need.
    fn note(
        &mut self,
        hart: usize,
        request: DataRequest,
        response: DataResponse,
    ) -> Result<(), String> {
        let several = self.harts.len() > 1;
        let state = &mut self.harts[hart];
        if self.mode == Mode::Bare || !is_cacheable(request.addr) {
            // One such access is made at a time, so what is in the log is this one's.
            state.device_accesses.append(&mut self.io_log);
        }
        if response.walk {
            // The cache keeps the line of an AMO's read for the next access only.
            let last = state.made.last();
            if last.is_some_and(|m| m.request.op == DMEM_AMO && !m.request.write) {
                return Err(format!(
                    "hart {hart} walked page tables between the read and write of an AMO"
                ));
            }
            if several && self.check_code && !response.error {
                let values = state.walked.entry(request.addr).or_default();
                if !values.contains(&response.data) {
                    values.push(response.data);
                }
            }
            return Ok(());
        }
        let made = Made {
            #[cfg(feature = "probe")]
            cycle: self.cycles,
            request,
            response,
            overwritten: false,
        };
        state.made.push(made);
        if made.is_store() && !self.system.bus.is_mmio(request.addr) {
            self.stores.push((hart, request));
            for (other, state) in self.harts.iter_mut().enumerate() {
                for earlier in state.made.iter_mut().filter(|_| other != hart) {
                    earlier.overwritten |= earlier.request.addr == request.addr;
                }
            }
        }
        Ok(())
    }

    fn watch_fetches(&mut self, hart: usize) -> Result<(), String> {
        let bus = self.model.harts_out[hart];
        let state = &mut self.harts[hart];
        if bus.imem_resp_valid {
            let fetch_ = state
                .fetches
                .pop_front()
                .ok_or("a fetch answer to no request")?;
            let addr = fetch_.addr;
            let data = bus.imem_resp_rdata;
            if self.check_code && is_cacheable(addr) && !fetch_.abandoned {
                let now = fetch(&self.system, addr);
                let was = state.history.old.get(&addr);
                if now.is_none() != bus.imem_resp_err {
                    return Err(format!("wrong error answer to a fetch from {addr:#x}"));
                }
                if now.is_some_and(|now| now != data) && !was.is_some_and(|w| w.contains(&data)) {
                    return Err(format!(
                        "fetched {data:#x} from {addr:#x}, which has not been there since FENCE.I"
                    ));
                }
            }
            if !fetch_.abandoned {
                if state.fetched.len() == FETCH_HISTORY {
                    state.fetched.pop_front();
                }
                state.fetched.push_back(Fetched { addr, data });
            }
        }
        if bus.imem_req_valid && bus.imem_req_ready {
            let addr = bus.imem_req_addr;
            state.fetches.push_back(Fetch {
                addr,
                at: self.cycles,
                abandoned: false,
            });
            assert!(state.fetches.len() <= MAX_FETCHES, "too many fetches");
            if self.check_code {
                state.history.lines.insert(addr & !63);
            }
        }
        Ok(())
    }

    fn watch_data_request(&mut self, hart: usize) {
        let bus = &self.model.harts_out[hart];
        if bus.dmem_req_valid && bus.dmem_req_ready {
            let state = &mut self.harts[hart];
            assert!(state.data_request.is_none(), "two data accesses at once");
            state.data_request = Some(DataRequest {
                write: bus.dmem_req_we,
                op: bus.dmem_req_op,
                addr: bus.dmem_req_addr,
                bytes: bus.dmem_req_be,
                data: bus.dmem_req_wdata,
                at: self.cycles,
            });
        }
    }

    /// Checks what the data caches hold in the lines with these address bits 11:6:
    /// no line that one may write to is anywhere else, and each is what programs
    /// see and, if it is not modified, what the L2 cache or else memory has.
    pub fn check_set(&mut self, set: u64) -> Result<(), String> {
        const MODIFIED: u8 = 3;
        const EXCLUSIVE: u8 = 2;
        let settled = self.model.outputs.idle;
        for word in 0..8 {
            let mut held = self.model.caches(set << 3 | word);
            held.retain(|w| w.state != 0);
            for (i, a) in held.iter().enumerate() {
                for b in &held[i + 1..] {
                    if a.addr == b.addr
                        && (a.hart == b.hart || a.state >= EXCLUSIVE || b.state >= EXCLUSIVE)
                    {
                        return Err(format!("cycle {}: held twice: {a:x?}, {b:x?}", self.cycles));
                    }
                }
                let seen = self.system.bus.read(a.addr, 8, Access::Load).ok();
                let l2 = self.model.l2(a.addr);
                let ram = self.memory.as_mut().unwrap().read(a.addr);
                if let (true, Some((data, false))) = (settled, l2)
                    && ram != Some(data)
                {
                    return Err(format!(
                        "cycle {}: the L2 cache has {data:#x} at {:#x} as unmodified, but memory has {ram:x?}",
                        self.cycles, a.addr
                    ));
                }
                let memory = l2.map(|(data, _)| data).or(ram);
                if seen != Some(a.data) || (settled && a.state != MODIFIED && memory != seen) {
                    return Err(format!(
                        "cycle {}: {a:x?}, but programs see {seen:x?} and memory has {memory:x?}",
                        self.cycles
                    ));
                }
            }
        }
        Ok(())
    }
}
