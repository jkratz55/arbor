//! A name for a mounted volume that outlives this mount. The device number in
//! file metadata is reassigned after a restart or when a drive is reconnected.
//! This crate only holds the one system call the Rust libraries do not wrap.
#![deny(unsafe_op_in_unsafe_fn)]
use std::path::Path;

/// None if the volume has no identifier, as on some network and FAT volumes,
/// or if the platform offers none. Callers then fall back to the device number.
#[cfg(target_vendor = "apple")]
pub fn uuid(path: &Path) -> Option<[u8; 16]> {
    use std::{ffi::CString, mem::size_of, os::unix::ffi::OsStrExt};

    #[repr(C, packed(4))]
    struct Reply {
        length: u32,
        uuid: [u8; 16],
    }
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut request = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut reply = Reply {
        length: 0,
        uuid: [0; 16],
    };
    // SAFETY: path is a NUL-terminated string that outlives the call. request
    // is a fully initialized attrlist, and the reply buffer is writable for
    // exactly the size passed, so the kernel cannot write past it.
    let status = unsafe {
        libc::getattrlist(
            path.as_ptr(),
            (&raw mut request).cast(),
            (&raw mut reply).cast(),
            size_of::<Reply>(),
            libc::FSOPT_NOFOLLOW,
        )
    };
    let uuid = reply.uuid;
    (status == 0 && reply.length as usize == size_of::<Reply>() && uuid != [0; 16]).then_some(uuid)
}

#[cfg(not(target_vendor = "apple"))]
pub fn uuid(_: &Path) -> Option<[u8; 16]> {
    None
}

#[cfg(all(test, target_vendor = "apple"))]
mod tests {
    use super::*;

    #[test]
    fn nested_folders_share_the_volume_and_missing_paths_have_none() {
        let here = std::env::current_dir().unwrap();
        let id = uuid(&here).expect("APFS volumes have a UUID");
        assert_eq!(uuid(&here.join("src")), Some(id));
        assert_eq!(uuid(&here.join("missing")), None);
    }
}
