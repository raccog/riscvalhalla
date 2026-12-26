//! One visitor of the SSH server. `sunset` has the protocol, and this what it leaves to a server: who
//! may log in, how often one may try, and that there is one shell or one command, and nothing else. Bytes come and go
//! by its functions, none of which waits.
//!
//! How long a visitor may take to log in is for the caller, which has a clock.

#![cfg_attr(not(test), no_std)]

pub mod public_key;

use password::{Sha256, hmac};
use public_key::PublicKey;
pub use sunset::SignKey as HostKey;
use sunset::ed25519_dalek::SigningKey;
use sunset::{ChanData, ChanFail, ChanHandle, Event, PubKey, Runner, ServEvent, Server};

/// Keys that a visitor may show, or passwords, until one is right. As OpenSSH has it.
pub const ATTEMPTS: usize = 6;

/// What a packet may have at most, either way. The longest that OpenSSH sends is its list of
/// algorithms, some 1,600 bytes, and a channel gets at most 1,000 at a time.
pub const BUFFER: usize = 4096;

/// Of a command, in bytes. A longer one is refused.
pub const LONGEST_COMMAND: usize = 256;

/// The same for the same secret, and of no use to find that out.
pub fn host_key_of(secret: &[u8; 32]) -> HostKey {
    host_key(&hmac(secret, b"ssh host key"))
}

/// Of 32 random bytes.
pub fn host_key(random: &[u8; 32]) -> HostKey {
    HostKey::Ed25519(SigningKey::from_bytes(random))
}

/// What `ssh` shows after "SHA256:" when it does not know the key.
pub fn fingerprint(key: &HostKey) -> [u8; 43] {
    let PubKey::Ed25519(key) = key.pubkey() else {
        unreachable!("no other kind is made here")
    };
    let mut hash = Sha256::new();
    hash.add(&public_key::to_binary(&key.key.0));
    public_key::hash_to_text(&hash.finish())
}

/// The connection is to be closed: the visitor broke the protocol, or had all attempts.
#[derive(Debug, PartialEq, Eq)]
pub struct Ended;

impl From<sunset::Error> for Ended {
    fn from(_: sunset::Error) -> Self {
        Self
    }
}

pub struct Session<'a> {
    runner: Runner<'a, Server>,
    host_key: &'a HostKey,
    allowed: &'a [PublicKey],
    /// Keys and passwords that were not right.
    failed: usize,
    logged_in: bool,
    channel: Option<ChanHandle>,
    has_shell: bool,
    /// Which the shell is to run, in place of a prompt, and how long it is.
    command: Option<([u8; LONGEST_COMMAND], usize)>,
}

impl<'a> Session<'a> {
    pub fn new(
        input: &'a mut [u8; BUFFER],
        output: &'a mut [u8; BUFFER],
        host_key: &'a HostKey,
        allowed: &'a [PublicKey],
    ) -> Self {
        Self {
            runner: Runner::new_server(input, output),
            host_key,
            allowed,
            failed: 0,
            logged_in: false,
            channel: None,
            has_shell: false,
            command: None,
        }
    }

    /// Does all that can be done with what has come. To be called at first, and again after each of
    /// the functions below that did something.
    pub fn advance(&mut self) -> Result<(), Ended> {
        loop {
            let event = match self.runner.progress()? {
                Event::None => return Ok(()),
                Event::Progressed => continue,
                Event::Serv(event) => event,
                Event::Cli(_) => return Err(Ended),
            };
            // What is dropped here is refused.
            match event {
                ServEvent::Hostkeys(request) => request.hostkeys(&[self.host_key])?,
                // This comes for the first attempt, unless that is with a key or a password.
                ServEvent::FirstAuth(mut request) => {
                    request.enable_password_auth(false)?;
                    request.reject()?;
                }
                ServEvent::PasswordAuth(mut request) => {
                    request.enable_password_auth(false)?;
                    request.reject()?;
                    self.failed += 1;
                }
                // Once to ask whether the key would do, and then with a signature, which `sunset` has
                // checked.
                ServEvent::PubkeyAuth(mut request) => {
                    request.enable_password_auth(false)?;
                    let is_allowed = match request.pubkey()? {
                        PubKey::Ed25519(key) => self.allowed.contains(&key.key.0),
                        _ => false,
                    };
                    if is_allowed {
                        request.allow()?;
                    } else {
                        request.reject()?;
                        self.failed += 1;
                    }
                }
                ServEvent::Authenticated => self.logged_in = true,
                ServEvent::OpenSession(request) => {
                    if self.logged_in && self.channel.is_none() {
                        self.channel = Some(request.accept()?);
                    } else {
                        request.reject(ChanFail::SSH_OPEN_ADMINISTRATIVELY_PROHIBITED)?;
                    }
                }
                // There are no terminals to choose from, but without this `ssh` would not leave it to
                // the shell to show what is typed.
                ServEvent::SessionPty(request) => request.succeed()?,
                ServEvent::SessionShell(request) => {
                    if self.has_shell {
                        request.fail()?;
                    } else {
                        request.succeed()?;
                        self.has_shell = true;
                    }
                }
                ServEvent::SessionExec(request) => {
                    let new = request.raw_command()?.0;
                    let mut command = [0; LONGEST_COMMAND];
                    let length = new.len();
                    if self.has_shell || length > LONGEST_COMMAND {
                        request.fail()?;
                    } else {
                        command[..length].copy_from_slice(new);
                        self.command = Some((command, length));
                        request.succeed()?;
                        self.has_shell = true;
                    }
                }
                ServEvent::SessionSubsystem(_)
                | ServEvent::SessionEnv(_)
                | ServEvent::SessionWinChange(_)
                | ServEvent::PollAgain => {}
                ServEvent::Disconnected(_) | ServEvent::Defunct => return Err(Ended),
            }
            if self.failed >= ATTEMPTS {
                return Err(Ended);
            }
        }
    }

    /// Whether the visitor has logged in and asked for a shell, or for a command.
    pub fn has_shell(&self) -> bool {
        self.logged_in && self.has_shell
    }

    pub fn command(&self) -> Option<&[u8]> {
        let (command, length) = self.command.as_ref()?;
        Some(&command[..*length])
    }

    /// Whether the visitor has gone, or takes no more output. One whose input has ended may be there.
    pub fn has_left(&self) -> bool {
        (self.channel.as_ref()).is_none_or(|channel| self.runner.is_channel_closed(channel))
    }

    /// Whether `receive` would take anything.
    pub fn can_receive(&self) -> bool {
        self.runner.is_input_ready()
    }

    /// From the network. Returns how much of it was taken: no more than a packet.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<usize, Ended> {
        Ok(self.runner.input(bytes)?)
    }

    /// What is to go to the network.
    pub fn to_send(&mut self) -> &[u8] {
        self.runner.output_buf()
    }

    /// So many bytes of that have gone.
    pub fn sent(&mut self, count: usize) {
        self.runner.consume_output(count);
    }

    /// For the shell. None if nothing has been typed, and 0 bytes if nothing more will come.
    pub fn read(&mut self, bytes: &mut [u8]) -> Result<Option<usize>, Ended> {
        let Some(channel) = &self.channel else {
            return Ok(None);
        };
        if let Some((_, kind, _)) = self.runner.read_channel_ready() {
            let count = self.runner.read_channel(channel, kind, bytes)?;
            return Ok(Some(count));
        }
        let ended = self.runner.is_channel_eof(channel) || self.runner.is_channel_closed(channel);
        Ok(ended.then_some(0))
    }

    /// The shell has ended, with this for `ssh` to end with, and all that it printed was taken. Returns
    /// false if there is no room to say so yet. Afterwards there is only what is left to send.
    pub fn exit(&mut self, status: u32) -> Result<bool, Ended> {
        let Some(channel) = self.channel.take() else {
            return Ok(true);
        };
        match self.runner.channel_exit_status(&channel, status) {
            Ok(()) => {}
            Err(sunset::Error::BusySend { .. }) => {
                self.channel = Some(channel);
                return Ok(false);
            }
            Err(_) => return Err(Ended),
        }
        self.runner.channel_done(channel)?;
        Ok(true)
    }

    /// From the shell. Returns how many bytes there was room for.
    pub fn write(&mut self, bytes: &[u8]) -> Result<usize, Ended> {
        let channel = self.channel.as_ref().ok_or(Ended)?;
        if self.runner.is_channel_closed(channel) {
            return Err(Ended);
        }
        Ok(self
            .runner
            .write_channel(channel, ChanData::Normal, bytes)?)
    }
}

#[cfg(test)]
mod tests;
