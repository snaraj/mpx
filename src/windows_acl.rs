//! MPX state must belong to the calling user and exclude other user accounts.
//! Use an explicit protected DACL at creation, never a create-then-restrict window.
use super::{wide, Result, IO};
use std::ffi::c_void;
use std::fs::File;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;

type Ptr = *mut c_void;

#[repr(C)]
struct Attributes {
    size: u32,
    descriptor: Ptr,
    inherit: i32,
}
#[repr(C)]
struct Acl {
    revision: u8,
    reserved: u8,
    size: u16,
    count: u16,
    tail: u16,
}

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(process: Ptr, access: u32, token: *mut Ptr) -> i32;
    fn GetTokenInformation(token: Ptr, class: u32, data: Ptr, n: u32, used: *mut u32) -> i32;
    fn IsWellKnownSid(sid: Ptr, kind: u32) -> i32;
    fn EqualSid(a: Ptr, b: Ptr) -> i32;
    fn ConvertSidToStringSidW(sid: Ptr, text: *mut Ptr) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        version: u32,
        descriptor: *mut Ptr,
        size: *mut u32,
    ) -> i32;
    fn GetSecurityInfo(
        file: Ptr,
        kind: u32,
        flags: u32,
        owner: *mut Ptr,
        group: *mut Ptr,
        dacl: *mut *mut Acl,
        sacl: *mut Ptr,
        descriptor: *mut Ptr,
    ) -> u32;
    fn GetAce(acl: *mut Acl, i: u32, ace: *mut Ptr) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(p: Ptr) -> Ptr;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        sharing: u32,
        attrs: *const Attributes,
        disposition: u32,
        flags: u32,
        template: Ptr,
    ) -> Ptr;
    fn CreateDirectoryW(name: *const u16, attr: *const Attributes) -> i32;
}
struct Allocation(Ptr);
impl Drop for Allocation {
    fn drop(&mut self) {
        // SAFETY: all allocations are returned by the security APIs above.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn with_user<T>(use_sid: impl FnOnce(Ptr) -> Result<T>) -> Result<T> {
    // SAFETY: TOKEN_QUERY only. TokenUser starts with an aligned SID pointer
    // into this buffer, kept alive until use_sid returns. A SID fits in 68 bytes.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(-1isize as Ptr, 8, &mut token) == 0 {
            return Err(IO);
        }
        let handle = OwnedHandle::from_raw_handle(token);
        let mut buf = [0usize; 32];
        let mut used = 0;
        if GetTokenInformation(
            handle.as_raw_handle(),
            1,
            buf.as_mut_ptr().cast(),
            std::mem::size_of_val(&buf) as u32,
            &mut used,
        ) == 0
            || buf[0] == 0
        {
            return Err(IO);
        }
        use_sid(buf[0] as Ptr)
    }
}

fn attributes<T>(dir: bool, op: impl FnOnce(&Attributes) -> Result<T>) -> Result<T> {
    with_user(|user| {
        // SAFETY: successful conversions return NUL-terminated text and a
        // self-relative descriptor. Neither is retained by CreateDirectoryW.
        unsafe {
            let mut raw = null_mut();
            if ConvertSidToStringSidW(user, &mut raw) == 0 {
                return Err(IO);
            }
            let text = Allocation(raw);
            let mut sddl: Vec<u16> = if dir {
                "D:P(A;OICI;FA;;;"
            } else {
                "D:P(A;;FA;;;"
            }
            .encode_utf16()
            .collect();
            let mut cursor = text.0.cast::<u16>();
            while *cursor != 0 {
                sddl.push(*cursor);
                cursor = cursor.add(1);
            }
            sddl.extend([b')' as u16, 0]);
            let mut raw = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut raw,
                null_mut(),
            ) == 0
            {
                return Err(IO);
            }
            let desc = Allocation(raw);
            let attrs = Attributes {
                size: std::mem::size_of::<Attributes>() as u32,
                descriptor: desc.0,
                inherit: 0,
            };
            op(&attrs)
        }
    })
}

pub(super) fn create(path: &Path) -> Result<()> {
    let name = wide(path)?;
    attributes(true, |attrs| {
        // SAFETY: terminated name and live descriptor for the duration of the call.
        if unsafe { CreateDirectoryW(name.as_ptr(), attrs) } == 0
            && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(IO);
        }
        Ok(())
    })
}

pub(super) fn create_file(path: &Path, lock: bool) -> Result<File> {
    let name = wide(path)?;
    // OPEN_ALWAYS with no sharing for the lock. CREATE_NEW for private
    // staging, with delete sharing so the flushed file can be renamed.
    let (share, mode) = if lock {
        (0, 4)
    } else {
        (super::SHARE_READ | super::SHARE_DELETE, 1)
    };
    attributes(false, |attrs| {
        // SAFETY: live security descriptor and name. Transfer ownership only
        // when CreateFileW returns a valid synchronous file handle.
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                0xc0000000,
                share,
                attrs,
                mode,
                super::NOFOLLOW,
                null_mut(),
            )
        };
        if h == -1isize as Ptr {
            return Err(
                if lock && std::io::Error::last_os_error().raw_os_error() == Some(32) {
                    "busy"
                } else {
                    IO
                },
            );
        }
        Ok(unsafe { File::from_raw_handle(h) })
    })
}

pub(super) fn verify(file: &File) -> Result<()> {
    with_user(|user| {
        // SAFETY: owner, ACL and ACE borrow the returned security descriptor.
        // The OS can retain LocalSystem alongside the calling user. Reject
        // other users, groups, object-specific entries and non-inheriting folders.
        unsafe {
            let (mut owner, mut acl, mut raw) = (null_mut(), null_mut(), null_mut());
            if GetSecurityInfo(
                file.as_raw_handle(),
                1,
                5,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut raw,
            ) != 0
            {
                return Err(IO);
            }
            let _desc = Allocation(raw);
            if owner.is_null()
                || EqualSid(user, owner) == 0
                || acl.is_null()
                || !(1..=2).contains(&(*acl).count)
            {
                return Err(IO);
            }
            let folder = file.metadata().map_err(|_| IO)?.is_dir();
            let mut caller = false;
            for index in 0..u32::from((*acl).count) {
                let mut ace = null_mut();
                if GetAce(acl, index, &mut ace) == 0 || ace.is_null() {
                    return Err(IO);
                }
                let p = ace.cast::<u8>();
                // ACCESS_ALLOWED_ACE begins with a four-byte header and
                // a four-byte mask followed by the validated SID.
                if *p != 0 || *p.add(1) & 0x0c != 0 || (folder && *p.add(1) & 3 != 3) {
                    return Err(IO);
                }
                let sid = p.add(8).cast();
                if EqualSid(user, sid) != 0 {
                    caller = true;
                } else if IsWellKnownSid(sid, 22) == 0 {
                    return Err(IO);
                }
            }
            if !caller {
                return Err(IO);
            }
            Ok(())
        }
    })
}
