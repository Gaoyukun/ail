use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;

use portable_pty::MasterPty;

pub(super) fn nonblocking(master: &dyn MasterPty) -> io::Result<RawFd> {
    let fd = master.as_raw_fd().expect("Linux PTY has a file descriptor");
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

pub(super) fn wait(fd: RawFd, events: i16, stop: &UnixStream) -> io::Result<bool> {
    let mut fds = [
        libc::pollfd {
            fd,
            events,
            revents: 0,
        },
        libc::pollfd {
            fd: stop.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    loop {
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, -1) } >= 0 {
            return Ok(fds[1].revents == 0);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

pub(super) fn read(
    reader: &mut impl Read,
    fd: RawFd,
    stop: &UnixStream,
    buffer: &mut [u8],
) -> io::Result<usize> {
    let mut stopped = false;
    loop {
        match reader.read(buffer) {
            Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(0),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if stopped {
                    return Ok(0);
                }
                stopped = !wait(fd, libc::POLLIN, stop)?;
            }
            result => return result,
        }
    }
}

pub(super) fn write(
    writer: &mut impl Write,
    fd: RawFd,
    stop: &UnixStream,
    mut data: &[u8],
) -> io::Result<()> {
    while !data.is_empty() && wait(fd, libc::POLLOUT, stop)? {
        match writer.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => data = &data[count..],
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
