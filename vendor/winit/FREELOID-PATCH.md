# Native Wayland file drops

This is winit 0.30.13 from crates.io, licensed under Apache-2.0 (see LICENSE).
Freeloid uses a local Cargo patch because this release does not receive file
drag-and-drop events on Wayland.

Local changes bind the existing Smithay data-device manager per seat, accept
`text/uri-list` with the copy action, read the URI list asynchronously through
the existing calloop event loop, and emit the normal `HoveredFile`,
`HoveredFileCancelled`, and `DroppedFile` events. URI decoding preserves Unix
filename bytes and ignores remote URLs. Leaving before dropping cancels the
pending pipe; leaving after dropping allows the transfer to finish.

Only the Wayland implementation and its percent-encoding feature dependency
change. Window backend selection and X11 file handling stay upstream defaults.
