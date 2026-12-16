// SPDX-License-Identifier: GPL-3.0-only

//! Code the Windows and Linux agents share, with nothing of either system:
//! the D-Bus framing of the port stream, the zbus transport over it, and the
//! MS-RDPECLIP file lists.

pub mod filelist;
pub mod framing;
pub mod transport;
