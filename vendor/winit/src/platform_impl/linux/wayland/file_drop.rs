//! Receive native Wayland file offers without blocking the window event loop.

use std::cell::RefCell;
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::rc::Rc;

use calloop::{PostAction, RegistrationToken};
use percent_encoding::percent_decode;
use sctk::data_device_manager::data_device::{DataDeviceData, DataDeviceHandler};
use sctk::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use sctk::reexports::client::protocol::wl_data_device::WlDataDevice;
use sctk::reexports::client::protocol::wl_data_device_manager::DndAction;
use sctk::reexports::client::protocol::wl_seat::WlSeat;
use sctk::reexports::client::protocol::wl_surface::WlSurface;
use sctk::reexports::client::{Connection, Proxy, QueueHandle};

use super::state::WinitState;
use super::WindowId;
use crate::event::WindowEvent;

const URI_LIST: &str = "text/uri-list";
const MAX_URI_LIST_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
pub struct FileDrop {
    offer: DragOffer,
    window_id: WindowId,
    bytes: Vec<u8>,
    paths: Vec<PathBuf>,
    read_complete: bool,
    dropped: bool,
    cancelled: bool,
    finished: bool,
    source: Option<RegistrationToken>,
}

impl FileDrop {
    fn finish(&mut self, state: &mut WinitState) {
        if self.finished || !self.dropped || !self.read_complete {
            return;
        }
        self.finished = true;
        if !self.cancelled {
            if !self.paths.is_empty() && state.windows.get_mut().contains_key(&self.window_id) {
                for path in &self.paths {
                    state
                        .events_sink
                        .push_window_event(WindowEvent::DroppedFile(path.clone()), self.window_id);
                }
                state.dispatched_events = true;
            }
            self.offer.finish();
        }
        self.offer.destroy();
    }
}

fn local_paths(bytes: &[u8]) -> Vec<PathBuf> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() || line.starts_with(b"#") {
                return None;
            }
            let path = if let Some(rest) = line.strip_prefix(b"file://") {
                if rest.starts_with(b"/") {
                    rest
                } else {
                    rest.strip_prefix(b"localhost")?
                }
            } else {
                line.strip_prefix(b"file:")?
            };
            if !path.starts_with(b"/") {
                return None;
            }
            let decoded = percent_decode(path).collect::<Vec<_>>();
            if decoded.contains(&0) {
                return None;
            }
            Some(PathBuf::from(std::ffi::OsString::from_vec(decoded)))
        })
        .collect()
}

impl WinitState {
    pub(super) fn cancel_file_drop(&mut self, seat: &WlSeat) {
        let transfer = self
            .seats
            .get_mut(&seat.id())
            .and_then(|seat| seat.file_drop.take());
        if let Some(transfer) = transfer {
            let mut transfer = transfer.borrow_mut();
            self.events_sink
                .push_window_event(WindowEvent::HoveredFileCancelled, transfer.window_id);
            self.dispatched_events = true;
            // A drop can finish asynchronously after the pointer leaves the surface.
            if !transfer.dropped {
                transfer.cancelled = true;
                if let Some(source) = transfer.source.take() {
                    self.loop_handle.remove(source);
                }
            }
        }
    }
}

impl DataDeviceHandler for WinitState {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        device: &WlDataDevice,
        _: f64,
        _: f64,
        surface: &WlSurface,
    ) {
        let Some(data) = device.data::<DataDeviceData>() else {
            return;
        };
        self.cancel_file_drop(data.seat());
        let Some(offer) = data.drag_offer() else {
            return;
        };
        let window_id = super::make_wid(surface);
        if !self.windows.get_mut().contains_key(&window_id)
            || !offer.with_mime_types(|types| types.iter().any(|mime| mime == URI_LIST))
        {
            offer.accept_mime_type(offer.serial, None);
            return;
        }
        offer.accept_mime_type(offer.serial, Some(URI_LIST.into()));
        // Importing files copies their paths; it must never request a source-file move.
        offer.set_actions(DndAction::Copy, DndAction::Copy);
        let pipe = match offer.receive(URI_LIST.into()) {
            Ok(pipe) => pipe,
            Err(error) => {
                tracing::warn!("Could not receive Wayland file offer: {error}");
                offer.accept_mime_type(offer.serial, None);
                return;
            }
        };
        let transfer = Rc::new(RefCell::new(FileDrop {
            offer,
            window_id,
            bytes: Vec::new(),
            paths: Vec::new(),
            read_complete: false,
            dropped: false,
            cancelled: false,
            finished: false,
            source: None,
        }));
        let pending = transfer.clone();
        let source = self.loop_handle.insert_source(pipe, move |_, file, state| {
            let mut transfer = pending.borrow_mut();
            let mut buffer = [0; 8192];
            // SAFETY: reading the ready pipe does not close or replace its registered FD.
            match unsafe { file.get_mut() }.read(&mut buffer) {
                Ok(0) => {
                    transfer.paths = local_paths(&transfer.bytes);
                    transfer.bytes.clear();
                }
                Ok(count) if transfer.bytes.len() + count <= MAX_URI_LIST_BYTES => {
                    transfer.bytes.extend_from_slice(&buffer[..count]);
                    return PostAction::Continue;
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) =>
                {
                    return PostAction::Continue;
                }
                result => {
                    tracing::warn!("Could not read Wayland file offer: {result:?}");
                    transfer.cancelled = true;
                }
            }
            transfer.read_complete = true;
            transfer.source = None;
            if !transfer.dropped && !transfer.cancelled {
                for path in &transfer.paths {
                    state.events_sink.push_window_event(
                        WindowEvent::HoveredFile(path.clone()),
                        transfer.window_id,
                    );
                }
                state.dispatched_events = true;
            }
            transfer.finish(state);
            PostAction::Remove
        });
        match source {
            Ok(source) => {
                transfer.borrow_mut().source = Some(source);
                if let Some(seat) = self.seats.get_mut(&data.seat().id()) {
                    seat.file_drop = Some(transfer);
                } else {
                    self.loop_handle.remove(source);
                }
            }
            Err(error) => {
                let transfer = transfer.borrow();
                transfer.offer.accept_mime_type(transfer.offer.serial, None);
                tracing::warn!("Could not watch Wayland file offer: {error}");
            }
        }
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, device: &WlDataDevice) {
        if let Some(data) = device.data::<DataDeviceData>() {
            self.cancel_file_drop(data.seat());
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, device: &WlDataDevice) {
        let Some(data) = device.data::<DataDeviceData>() else {
            return;
        };
        let transfer = self
            .seats
            .get_mut(&data.seat().id())
            .and_then(|seat| seat.file_drop.clone());
        if let Some(transfer) = transfer {
            let mut transfer = transfer.borrow_mut();
            transfer.dropped = true;
            if let Some(offer) = data.drag_offer() {
                transfer.offer = offer;
            }
            transfer.finish(self);
        }
    }
}

impl DataOfferHandler for WinitState {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}

// Receiving files needs no data source and does not read clipboard contents.
sctk::reexports::client::delegate_dispatch!(WinitState: [
    sctk::reexports::client::protocol::wl_data_device_manager::WlDataDeviceManager:
        sctk::globals::GlobalData
] => sctk::data_device_manager::DataDeviceManagerState);
sctk::reexports::client::delegate_dispatch!(WinitState: [
    sctk::reexports::client::protocol::wl_data_device::WlDataDevice:
        sctk::data_device_manager::data_device::DataDeviceData
] => sctk::data_device_manager::DataDeviceManagerState);
sctk::reexports::client::delegate_dispatch!(WinitState: [
    sctk::reexports::client::protocol::wl_data_offer::WlDataOffer:
        sctk::data_device_manager::data_offer::DataOfferData
] => sctk::data_device_manager::DataDeviceManagerState);
