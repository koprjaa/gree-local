// Project: gree-local
// File: src/hci.rs
// Description: Passive BLE scan over a raw HCI socket, without bluetoothd.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! Needs CAP_NET_RAW and CAP_NET_ADMIN. Only legacy LE advertising reports are read.

pub const LE_META: u8 = 0x3E;
pub const LE_ADV_REPORT: u8 = 0x02;

/// One advertising report: address (as printed by BlueZ), AD payload, RSSI.
#[derive(Debug, PartialEq)]
pub struct Report<'a> {
    pub addr: String,
    pub data: &'a [u8],
    pub rssi: i8,
}

/// Splits an HCI LE Meta event (`04 3E len 02 num ...`) into advertising reports.
pub fn reports(pkt: &[u8]) -> Result<Vec<Report<'_>>, String> {
    let short = || "truncated advertising report".to_string();
    let num = *pkt.get(4).ok_or_else(short)?;
    let mut p = 5;
    let mut out = Vec::new();
    for _ in 0..num {
        let addr = pkt.get(p + 2..p + 8).ok_or_else(short)?;
        let addr = addr
            .iter()
            .rev()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        let dlen = *pkt.get(p + 8).ok_or_else(short)? as usize;
        let data = pkt.get(p + 9..p + 9 + dlen).ok_or_else(short)?;
        let rssi = *pkt.get(p + 9 + dlen).ok_or_else(short)? as i8;
        p += 10 + dlen;
        out.push(Report { addr, data, rssi });
    }
    Ok(out)
}

/// Walks length/type/value AD structures. Stops at a zero length, like the BLE spec says.
pub fn ad_structures(data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() && data[i] != 0 {
        let n = data[i] as usize;
        let typ = match data.get(i + 1) {
            Some(t) => *t,
            None => break,
        };
        let end = (i + 1 + n).min(data.len());
        out.push((typ, &data[(i + 2).min(end)..end]));
        i += 1 + n;
    }
    out
}

#[cfg(target_os = "linux")]
pub use linux::Scanner;

#[cfg(target_os = "linux")]
mod linux {
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    const AF_BLUETOOTH: libc::c_int = 31;
    const BTPROTO_HCI: libc::c_int = 1;
    const SOL_HCI: libc::c_int = 0;
    const HCI_FILTER: libc::c_int = 2;
    const HCIDEVUP: libc::c_ulong = 0x400448C9;

    #[repr(C)]
    struct SockaddrHci {
        family: libc::sa_family_t,
        dev: u16,
        channel: u16,
    }

    pub struct Scanner {
        fd: OwnedFd,
    }

    fn check(rc: libc::c_int) -> io::Result<libc::c_int> {
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(rc)
        }
    }

    impl Scanner {
        /// Opens hci`dev`, keeps only LE Meta events and starts a passive scan (60 ms interval, 30 ms window).
        pub fn open(dev: u16) -> io::Result<Self> {
            // SAFETY: plain syscalls on a socket we own; every return code is checked.
            unsafe {
                let raw = check(libc::socket(AF_BLUETOOTH, libc::SOCK_RAW, BTPROTO_HCI))?;
                let fd = OwnedFd::from_raw_fd(raw);
                if libc::ioctl(raw, HCIDEVUP as _, dev as libc::c_ulong) < 0 {
                    let e = io::Error::last_os_error();
                    if e.raw_os_error() != Some(libc::EALREADY) {
                        return Err(e);
                    }
                }
                let addr = SockaddrHci {
                    family: AF_BLUETOOTH as libc::sa_family_t,
                    dev,
                    channel: 0,
                };
                check(libc::bind(
                    raw,
                    &addr as *const _ as *const libc::sockaddr,
                    std::mem::size_of::<SockaddrHci>() as libc::socklen_t,
                ))?;
                // struct hci_filter: type mask (event packets), event mask (LE Meta), opcode 0
                let mut filter = [0u8; 16];
                filter[0..4].copy_from_slice(&(1u32 << 4).to_le_bytes());
                filter[8..12].copy_from_slice(&(1u32 << (super::LE_META - 32)).to_le_bytes());
                check(libc::setsockopt(
                    raw,
                    SOL_HCI,
                    HCI_FILTER,
                    filter.as_ptr() as *const libc::c_void,
                    filter.len() as libc::socklen_t,
                ))?;
                let s = Scanner { fd };
                s.command(0x000C, &[0x00, 0x00])?; // scan off, in case it was left on
                s.command(0x000B, &[0x00, 0x60, 0x00, 0x30, 0x00, 0x00, 0x00])?; // passive, 60/30 ms
                s.command(0x000C, &[0x01, 0x00])?; // scan on, no duplicate filter (we want repeats)
                Ok(s)
            }
        }

        /// Sends an LE controller command (OGF 0x08).
        fn command(&self, ocf: u16, params: &[u8]) -> io::Result<()> {
            let op = (ocf | (0x08 << 10)).to_le_bytes();
            let mut pkt = vec![0x01, op[0], op[1], params.len() as u8];
            pkt.extend_from_slice(params);
            // SAFETY: writes an owned buffer to our socket.
            let n = unsafe {
                libc::write(
                    self.fd.as_raw_fd(),
                    pkt.as_ptr() as *const libc::c_void,
                    pkt.len(),
                )
            };
            check(n as libc::c_int).map(|_| ())
        }

        /// Blocks until the next HCI packet arrives.
        pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
            // SAFETY: reads into a buffer we own, bounded by its length.
            let n = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            check(n as libc::c_int).map(|n| n as usize)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_report_with_eye_payload() {
        // 04 3E len 02 num=1 | evt_type addr_type addr(6, reversed) dlen data rssi
        let mut pkt = vec![0x04, 0x3E, 0x00, 0x02, 0x01, 0x00, 0x00];
        pkt.extend_from_slice(&[0x01, 0x00, 0x00, 0xF4, 0xD9, 0x7C]);
        let data = [0x07, 0xFF, 0x9A, 0x08, 0x01, 0x81, 0x08, 0xB4];
        pkt.push(data.len() as u8);
        pkt.extend_from_slice(&data);
        pkt.push(0xC4); // -60
        let r = reports(&pkt).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].addr, "7C:D9:F4:00:00:01");
        assert_eq!(r[0].rssi, -60);
        let ad = ad_structures(r[0].data);
        assert_eq!(ad, vec![(0xFF, &data[2..])]);
    }

    #[test]
    fn truncated_report_is_an_error() {
        assert!(reports(&[0x04, 0x3E, 0x00, 0x02, 0x01, 0x00]).is_err());
        assert!(reports(&[0x04, 0x3E]).is_err());
    }
}
