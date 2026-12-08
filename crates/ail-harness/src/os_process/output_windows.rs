use std::io::{self, Read as _};
use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::Threading::GetCurrentThread;

pub struct OutputStop(Arc<ReadGate>);
pub struct OutputRead {
    gate: Arc<ReadGate>,
    thread: Option<Arc<OwnedHandle>>,
}

#[derive(Default)]
struct ReadGate {
    state: Mutex<ReadState>,
    completed: Notify,
}

#[derive(Default)]
struct ReadState {
    cancelled: bool,
    active: Option<Arc<OwnedHandle>>,
}

struct ActiveRead<'a>(&'a ReadGate);

impl Drop for ActiveRead<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().active = None;
        self.0.completed.notify_waiters();
    }
}

pub fn channel() -> io::Result<(OutputStop, OutputRead)> {
    let gate = Arc::new(ReadGate::default());
    Ok((OutputStop(gate.clone()), OutputRead { gate, thread: None }))
}

impl OutputStop {
    pub async fn cancel(self) -> io::Result<()> {
        self.0.state.lock().unwrap().cancelled = true;
        loop {
            let completed = self.0.completed.notified();
            tokio::pin!(completed);
            completed.as_mut().enable();
            {
                let state = self.0.state.lock().unwrap();
                let Some(thread) = &state.active else {
                    return Ok(());
                };
                if unsafe { CancelSynchronousIo(thread.as_raw_handle()) } == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_NOT_FOUND as i32) {
                        return Err(error);
                    }
                }
            }
            let _ = tokio::time::timeout(Duration::from_millis(1), completed).await;
        }
    }
}

impl OutputRead {
    pub fn prepare(&mut self, _pipe: &io::PipeReader) -> io::Result<()> {
        let current = unsafe { BorrowedHandle::borrow_raw(GetCurrentThread()) };
        self.thread = Some(Arc::new(current.try_clone_to_owned()?));
        Ok(())
    }

    pub fn read(&self, pipe: &mut io::PipeReader, buf: &mut [u8]) -> io::Result<usize> {
        let active = {
            let mut state = self.gate.state.lock().unwrap();
            if state.cancelled {
                return Ok(0);
            }
            state.active.clone_from(&self.thread);
            ActiveRead(&self.gate)
        };
        let result = pipe.read(buf);
        drop(active);
        if self.gate.state.lock().unwrap().cancelled {
            return Ok(0);
        }
        result
    }
}
