// SPDX-License-Identifier: GPL-3.0-only

//! virtio-serial port I/O and D-Bus session framing.
//!
//! The port is one byte stream that outlives host connections. When the host
//! side reconnects (host process restart, new `Chardev.Register`), a new
//! D-Bus session starts on the same stream with a fresh SASL handshake.
//!
//! The vioserial driver does not complete a pending read when the host goes
//! away, so a disconnect cannot be seen from the read side. Two mechanisms
//! keep the guest in sync:
//!
//! * `Framer` (from `qdw_agent_common::framing`) follows the D-Bus framing (SASL lines, then message headers).
//!   A NUL byte where a new message would start is the first byte of a new
//!   handshake: that is a new session, whatever happened before.
//! * A monitor thread polls `HostConnected` with `IOCTL_GET_INFORMATION`. On
//!   a disconnect it cancels the pending I/O and resets the framer, so a
//!   message cut in the middle cannot swallow the next handshake.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use windows_sys::Win32::Foundation::{
    ERROR_IO_PENDING, ERROR_NO_SYSTEM_RESOURCES, ERROR_OPERATION_ABORTED, GENERIC_READ,
    GENERIC_WRITE, GetLastError,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED,
};

use qdw_agent_common::framing::{FrameOut, Framer, Outgoing, PortEvent, Resync};

use crate::win::{Event, OwnedHandle, wide};

/// `CTL_CODE(FILE_DEVICE_UNKNOWN, 0x800, METHOD_OUT_DIRECT, FILE_ANY_ACCESS)`
const IOCTL_GET_INFORMATION: u32 = (0x22 << 16) | (0x800 << 2) | 2;
const READ_CHUNK: usize = 64 * 1024;
/// The largest piece written at once: vioserial refuses larger writes.
const WRITE_CHUNK: usize = 64 * 1024;
/// How often and how long to wait when vioserial is out of buffers.
const WRITE_BUSY_TRIES: u32 = 200;
const WRITE_BUSY_WAIT: Duration = Duration::from_millis(10);
const MONITOR_PERIOD: Duration = Duration::from_millis(200);
pub struct Port {
    handle: OwnedHandle,
    /// Generation of the session allowed to write.
    pub generation: AtomicU64,
    reset_framer: AtomicBool,
}

impl Port {
    /// Opens `\\.\Global\<name>` and starts the reader, writer and monitor
    /// threads.
    pub fn open(
        name: &str,
    ) -> io::Result<(
        Arc<Port>,
        mpsc::UnboundedReceiver<PortEvent>,
        mpsc::Sender<Outgoing>,
    )> {
        let path = wide(format!(r"\\.\Global\{name}"));
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        let port = Arc::new(Port {
            handle: OwnedHandle::new(h)?,
            generation: AtomicU64::new(0),
            reset_framer: AtomicBool::new(false),
        });

        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let (out_tx, out_rx) = mpsc::channel::<Outgoing>(64);

        {
            let port = port.clone();
            let ev_tx = ev_tx.clone();
            std::thread::Builder::new()
                .name("port-reader".into())
                .spawn(move || port.reader(ev_tx))?;
        }
        {
            let port = port.clone();
            std::thread::Builder::new()
                .name("port-writer".into())
                .spawn(move || port.writer(out_rx))?;
        }
        {
            let port = port.clone();
            std::thread::Builder::new()
                .name("port-monitor".into())
                .spawn(move || port.monitor(ev_tx))?;
        }
        Ok((port, ev_rx, out_tx))
    }

    /// Overlapped I/O helper: issue `op` and wait for completion.
    /// Returns the transferred byte count.
    fn overlapped(
        &self,
        event: &Event,
        op: impl FnOnce(*mut OVERLAPPED) -> i32,
    ) -> io::Result<u32> {
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = event.raw();
        let ok = op(&mut ov);
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
        }
        let mut n = 0u32;
        if unsafe { GetOverlappedResult(self.handle.raw(), &ov, &mut n, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(n)
    }

    fn reader(&self, events: mpsc::UnboundedSender<PortEvent>) {
        let event = Event::new(true).expect("read event");
        let mut buf = vec![0u8; READ_CHUNK];
        let mut framer = Framer::default();
        let mut resync = Resync::default();
        let mut last_read = Instant::now();
        loop {
            let res = self.overlapped(&event, |ov| unsafe {
                ReadFile(
                    self.handle.raw(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    std::ptr::null_mut(),
                    ov,
                )
            });
            if self.reset_framer.swap(false, Ordering::AcqRel) {
                framer = Framer::default();
                resync = Resync::default();
            }
            let gap = last_read.elapsed();
            last_read = Instant::now();
            match res {
                Ok(0) => std::thread::sleep(MONITOR_PERIOD),
                Ok(n) => {
                    let Some(chunk) = resync.filter(&mut framer, gap, &buf[..n as usize]) else {
                        continue;
                    };
                    let mut pending: Vec<u8> = Vec::new();
                    framer.feed(&chunk, |out| match out {
                        FrameOut::NewSession => {
                            if !pending.is_empty() {
                                let _ = events.send(PortEvent::Data(std::mem::take(&mut pending)));
                            }
                            let _ = events.send(PortEvent::NewSession);
                        }
                        FrameOut::Bytes(b) => pending.extend_from_slice(b),
                    });
                    if !pending.is_empty() && events.send(PortEvent::Data(pending)).is_err() {
                        return;
                    }
                }
                Err(e) => match e.raw_os_error().map(|c| c as u32) {
                    // Cancelled by the monitor on disconnect, or no host yet.
                    Some(ERROR_OPERATION_ABORTED) | Some(ERROR_NO_SYSTEM_RESOURCES) => {
                        std::thread::sleep(MONITOR_PERIOD)
                    }
                    _ => {
                        tracing::error!("virtio-serial read failed: {e}");
                        std::thread::sleep(Duration::from_secs(1));
                    }
                },
            }
            if events.is_closed() {
                return;
            }
        }
    }

    fn writer(&self, mut out: mpsc::Receiver<Outgoing>) {
        let event = Event::new(true).expect("write event");
        while let Some((generation, data)) = out.blocking_recv() {
            let mut pos = 0;
            let mut busy = 0;
            while pos < data.len() {
                if generation != self.generation.load(Ordering::Acquire) {
                    break; // the session that queued this is gone
                }
                // vioserial refuses a large write (ERROR_NO_SYSTEM_RESOURCES):
                // a large message goes in pieces.
                let chunk = &data[pos..data.len().min(pos + WRITE_CHUNK)];
                match self.overlapped(&event, |ov| unsafe {
                    WriteFile(
                        self.handle.raw(),
                        chunk.as_ptr(),
                        chunk.len() as u32,
                        std::ptr::null_mut(),
                        ov,
                    )
                }) {
                    Ok(n) => {
                        pos += n as usize;
                        busy = 0;
                    }
                    // Out of buffers for a moment: the same piece again.
                    Err(e)
                        if e.raw_os_error() == Some(ERROR_NO_SYSTEM_RESOURCES as i32)
                            && busy < WRITE_BUSY_TRIES =>
                    {
                        busy += 1;
                        std::thread::sleep(WRITE_BUSY_WAIT);
                    }
                    Err(e) => {
                        // A message cut short breaks the D-Bus stream: the
                        // host starts a new session.
                        if e.raw_os_error() != Some(ERROR_OPERATION_ABORTED as i32) {
                            tracing::warn!("virtio-serial write failed: {e}");
                        }
                        break;
                    }
                }
            }
        }
    }

    /// `HostConnected` from the vioserial driver.
    fn host_connected(&self, event: &Event) -> io::Result<bool> {
        // VIRTIO_PORT_INFO { UINT Id; BOOLEAN OutVqFull; BOOLEAN HostConnected; ... Name }
        let mut info = [0u8; 512];
        let len = info.len() as u32;
        self.overlapped(event, |ov| unsafe {
            DeviceIoControl(
                self.handle.raw(),
                IOCTL_GET_INFORMATION,
                std::ptr::null(),
                0,
                info.as_mut_ptr().cast(),
                len,
                std::ptr::null_mut(),
                ov,
            )
        })?;
        Ok(info[5] != 0)
    }

    fn monitor(&self, events: mpsc::UnboundedSender<PortEvent>) {
        let event = Event::new(true).expect("ioctl event");
        let mut connected = false;
        loop {
            match self.host_connected(&event) {
                Ok(now) => {
                    if connected && !now {
                        tracing::info!("host disconnected from the port");
                        self.reset_framer.store(true, Ordering::Release);
                        // Kick the pending read and any write blocked on a full queue.
                        unsafe { CancelIoEx(self.handle.raw(), std::ptr::null()) };
                        if events.send(PortEvent::HostDisconnected).is_err() {
                            return;
                        }
                    } else if !connected && now {
                        tracing::info!("host connected to the port");
                    }
                    connected = now;
                }
                Err(e) => tracing::debug!("IOCTL_GET_INFORMATION failed: {e}"),
            }
            if events.is_closed() {
                return;
            }
            std::thread::sleep(MONITOR_PERIOD);
        }
    }
}
