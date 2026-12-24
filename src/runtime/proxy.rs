//! Duplex stdio relay. Keep at most one pending chunk per direction, even if
//! the other end is writing a response much larger than the pipe capacity.
use super::{wait, PollFd, IN};
use crate::runtime::OUT;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

const CHUNK: usize = 65_536;
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(2);
const GETFL: i32 = 3;
const SETFL: i32 = 4;
const NONBLOCK: i32 = 0o4000;

extern "C" {
    fn fcntl(fd: i32, op: i32, ...) -> i32;
}

struct Output {
    file: File,
    flags: i32,
}

impl Output {
    fn new(file: File) -> io::Result<Self> {
        let fd = file.as_raw_fd();
        // SAFETY: F_GETFL has no third argument, F_SETFL takes an integer.
        let flags = unsafe { fcntl(fd, GETFL) };
        if flags < 0 || unsafe { fcntl(fd, SETFL, flags | NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { file, flags })
    }

    fn send(&mut self, mut data: &[u8]) -> io::Result<()> {
        let start = Instant::now();
        while !data.is_empty() {
            let left = OUTPUT_TIMEOUT
                .checked_sub(start.elapsed())
                .ok_or(ErrorKind::TimedOut)?;
            let mut fds = [PollFd::new(self.file.as_raw_fd(), OUT)];
            match wait(&mut fds, left.as_millis().max(1) as i32) {
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
                Ok(()) if fds[0].revents == 0 => return Err(ErrorKind::TimedOut.into()),
                _ => {}
            }
            match self.file.write(data) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => data = &data[n..],
                Err(e) if retry(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: duplicated stdout shares its flags with the original.
        unsafe {
            fcntl(self.file.as_raw_fd(), SETFL, self.flags);
        }
    }
}

fn retry(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock)
}

#[derive(Default)]
struct Flow {
    outstanding: usize,
    partial: bool,
    partial_reply: bool,
    eof: bool,
}

fn lines(chunk: &[u8]) -> usize {
    chunk.iter().filter(|&&b| b == b'\n').count()
}

impl Flow {
    fn input(&mut self, chunk: &[u8]) -> io::Result<()> {
        let count = if chunk.is_empty() {
            self.eof = true;
            usize::from(self.partial) // final line without a newline
        } else {
            self.partial = !chunk.ends_with(b"\n");
            lines(chunk)
        };
        self.outstanding = self
            .outstanding
            .checked_add(count)
            .ok_or(ErrorKind::InvalidData)?;
        Ok(())
    }

    fn output(&mut self, chunk: &[u8]) -> io::Result<()> {
        self.outstanding = self
            .outstanding
            .checked_sub(lines(chunk))
            .ok_or(ErrorKind::InvalidData)?;
        self.partial_reply = !chunk.ends_with(b"\n");
        Ok(())
    }

    fn finish(self) -> io::Result<()> {
        if self.eof && self.outstanding == 0 && !self.partial_reply {
            Ok(())
        } else {
            Err(ErrorKind::UnexpectedEof.into())
        }
    }
}

pub(super) fn pump(mut peer: UnixStream) -> io::Result<()> {
    // Direct descriptor I/O keeps poll in sync with actual pending bytes.
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut output = Output::new(File::from(io::stdout().as_fd().try_clone_to_owned()?))?;
    let mut flow = Flow::default();
    let mut incoming = vec![0; CHUNK];
    let mut outgoing = vec![0; CHUNK];
    let mut pending = 0..0;
    loop {
        let source = if !flow.eof && pending.is_empty() {
            input.as_raw_fd()
        } else {
            -1
        };
        let events = if pending.is_empty() { IN } else { IN | OUT };
        let mut fds = [
            PollFd::new(peer.as_raw_fd(), events),
            PollFd::new(source, IN),
        ];
        if let Err(e) = wait(&mut fds, -1) {
            if e.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        // Also read on HUP/ERR to deliver any buffered bytes before EOF.
        if fds[0].revents & !OUT != 0 {
            match peer.read(&mut incoming) {
                Ok(0) => return flow.finish(),
                Ok(n) => {
                    output.send(&incoming[..n])?;
                    flow.output(&incoming[..n])?;
                }
                Err(e) if retry(&e) => {}
                Err(e) => return Err(e),
            }
        }
        if fds[1].revents != 0 {
            match input.read(&mut outgoing) {
                Ok(n) => {
                    flow.input(&outgoing[..n])?;
                    pending = 0..n;
                    if n == 0 {
                        peer.shutdown(Shutdown::Write)?;
                    }
                }
                Err(e) if retry(&e) => {}
                Err(e) => return Err(e),
            }
        }
        if fds[0].revents & OUT != 0 && !pending.is_empty() {
            match peer.write(&outgoing[pending.clone()]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => pending.start += n,
                Err(e) if retry(&e) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_requests_large_replies_and_half_close() {
        let mut flow = Flow::default();
        flow.input(b"a").unwrap();
        flow.input(b"b\ncd\nef").unwrap();
        flow.output(&vec![b'x'; CHUNK]).unwrap();
        flow.output(b"x\n").unwrap();
        flow.input(b"").unwrap();
        assert_eq!(flow.outstanding, 2);
        flow.output(b"two\nthree\n").unwrap();
        assert!(flow.finish().is_ok());
    }

    #[test]
    fn lost_truncated_and_unexpected_replies_fail() {
        assert!(Flow::default().finish().is_err());
        for reply in [b"".as_slice(), b"partial", b"complete\npartial"] {
            let mut flow = Flow::default();
            flow.input(b"x\n").unwrap();
            flow.input(b"").unwrap();
            flow.output(reply).unwrap();
            assert!(flow.finish().is_err());
        }
        assert!(Flow::default().output(b"extra\n").is_err());
    }
}
