//! A folder only the current OS user can use, for the short-lived files that hold API keys
//! (PRD §15.1). Unix: mode 0700. Windows: a DACL with one entry, full control for the current
//! user, that does not inherit from the parent folder (so not Administrators, Users or other
//! accounts, which the app data folder may grant). Files made inside inherit that DACL.
//! An administrator can still take ownership of a file; this stops other accounts and other
//! software running as them from reading keys by accident, not a determined local admin.

use std::io;
use std::path::Path;

/// Creates `dir` (and parents) if needed and restricts it to the current user.
pub fn create_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    restrict(dir)
}

#[cfg(unix)]
fn restrict(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(windows)]
fn restrict(dir: &Path) -> io::Result<()> {
    win::restrict_to_current_user(dir)
}

#[cfg(windows)]
pub(crate) mod win {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetTokenInformation, PROTECTED_DACL_SECURITY_INFORMATION, SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// FILE_ALL_ACCESS: read, write, delete and change permissions.
    const FILE_ALL_ACCESS: u32 = 0x001F_01FF;

    /// The current user's token information, in a buffer aligned for `TOKEN_USER`.
    pub(crate) struct UserSid {
        buf: Vec<u64>,
    }

    impl UserSid {
        pub(crate) fn current() -> io::Result<UserSid> {
            unsafe {
                let mut token: HANDLE = std::ptr::null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut needed = 0u32;
                GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
                let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
                let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast::<c_void>(), (buf.len() * 8) as u32, &mut needed);
                let err = io::Error::last_os_error();
                CloseHandle(token);
                if ok == 0 {
                    return Err(err);
                }
                Ok(UserSid { buf })
            }
        }

        /// The SID, valid while `self` lives.
        pub(crate) fn sid(&self) -> *mut c_void {
            // SAFETY: `buf` holds a TOKEN_USER filled in by GetTokenInformation, and is 8-byte aligned.
            unsafe { (*self.buf.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }
    }

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn win32(code: u32) -> io::Result<()> {
        if code == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
    }

    /// Replaces the folder's DACL with one entry for the current user, inherited by what is made
    /// inside it, and cuts inheritance from the parent.
    pub(crate) fn restrict_to_current_user(dir: &Path) -> io::Result<()> {
        let user = UserSid::current()?;
        unsafe {
            let mut access: EXPLICIT_ACCESS_W = std::mem::zeroed();
            access.grfAccessPermissions = FILE_ALL_ACCESS;
            access.grfAccessMode = SET_ACCESS;
            access.grfInheritance = SUB_CONTAINERS_AND_OBJECTS_INHERIT;
            access.Trustee.MultipleTrusteeOperation = NO_MULTIPLE_TRUSTEE;
            access.Trustee.TrusteeForm = TRUSTEE_IS_SID;
            access.Trustee.TrusteeType = TRUSTEE_IS_USER;
            access.Trustee.ptstrName = user.sid().cast();
            let mut acl: *mut ACL = std::ptr::null_mut();
            win32(SetEntriesInAclW(1, &access, std::ptr::null(), &mut acl))?;
            let path = wide(dir);
            let set = SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                acl,
                std::ptr::null(),
            );
            LocalFree(acl.cast());
            win32(set)
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::win::UserSid;
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL_SIZE_INFORMATION, AclSizeInformation, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
        GetSecurityDescriptorControl,
    };

    const SE_DACL_PROTECTED: u16 = 0x1000;

    /// (number of entries, whether the first entry is for `sid`, whether the DACL is protected).
    fn read_dacl(path: &Path, sid: *mut std::ffi::c_void) -> (u32, bool, bool) {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        unsafe {
            let mut dacl = std::ptr::null_mut();
            let mut sd = std::ptr::null_mut();
            let r = GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            );
            assert_eq!(r, ERROR_SUCCESS);
            let mut info: ACL_SIZE_INFORMATION = std::mem::zeroed();
            assert_ne!(
                GetAclInformation(
                    dacl,
                    (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                    std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation
                ),
                0
            );
            let mut ace = std::ptr::null_mut();
            let mut first_is_user = false;
            if info.AceCount > 0 && GetAce(dacl, 0, &mut ace) != 0 {
                let a = ace.cast::<ACCESS_ALLOWED_ACE>();
                let ace_sid = std::ptr::addr_of_mut!((*a).SidStart).cast();
                first_is_user = EqualSid(ace_sid, sid) != 0;
            }
            let (mut control, mut rev) = (0u16, 0u32);
            assert_ne!(GetSecurityDescriptorControl(sd, &mut control, &mut rev), 0);
            LocalFree(sd);
            (info.AceCount, first_is_user, control & SE_DACL_PROTECTED != 0)
        }
    }

    #[test]
    fn the_folder_and_its_files_belong_to_the_current_user_alone() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("tmp");
        create_dir(&dir).unwrap();
        // Doing it again, as every chunk does, changes nothing.
        create_dir(&dir).unwrap();
        let user = UserSid::current().unwrap();
        assert_eq!(read_dacl(&dir, user.sid()), (1, true, true), "folder: one entry, ours, not inherited from the parent");

        // A parent folder normally grants Administrators and others; the file below must not.
        let file = dir.join("keys.yaml");
        std::fs::write(&file, "github:\n  - 'secret'\n").unwrap();
        let (n, ours, _) = read_dacl(&file, user.sid());
        assert_eq!((n, ours), (1, true), "a file made inside inherits the single entry");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "github:\n  - 'secret'\n", "we can still read and delete it");
        std::fs::remove_file(&file).unwrap();
    }
}
