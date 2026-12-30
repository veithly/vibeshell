//! Windows IPC is local to the process account (not one specific logon session).
//! Both pinned interprocess local-socket backends also reject remote pipe clients.

use anyhow::{ensure, Context, Result};
use interprocess::os::windows::security_descriptor::{AsSecurityDescriptorExt, SecurityDescriptor};
use std::io;
use std::mem::{size_of, MaybeUninit};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use widestring::{U16CStr, U16CString};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::ConvertSidToStringSidW, GetTokenInformation, TokenUser, PSID,
        SECURITY_MAX_SID_SIZE, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

const SYSTEM_SID: &str = "S-1-5-18";

/// # Safety
/// `sid` must remain a readable SID for the duration of the call.
unsafe fn sid_text(sid: PSID) -> Result<String> {
    ensure!(!sid.is_null(), "Missing Windows IPC identity");
    let mut text = ptr::null_mut();
    // SAFETY: The caller keeps the SID alive. On success Windows supplies a
    // NUL-terminated LocalAlloc string; copy it and free it even on decode error.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error()).context("Cannot encode Windows IPC identity");
    }
    let result = unsafe { U16CStr::from_ptr_str(text) }.to_string();
    unsafe { LocalFree(text.cast()) };
    result.context("Invalid Windows IPC identity")
}

pub(crate) fn process_user_sid() -> Result<String> {
    // TokenUser is the user's SID even when the elevated token's default
    // owner is a group. Never derive an ACL from environment variables.
    let mut raw = ptr::null_mut();
    // SAFETY: query only the current process, with a valid out parameter.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error()).context("Cannot open Windows IPC process token");
    }
    // SAFETY: OpenProcessToken returned a new owned handle on success.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };

    #[repr(C)]
    struct TokenBuffer {
        user: TOKEN_USER,
        _sid_storage: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut buffer = MaybeUninit::<TokenBuffer>::uninit();
    let mut written = 0;
    // SAFETY: the buffer is aligned for TOKEN_USER and includes space for
    // its variable-length SID. Only access the initialized field on success.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of::<TokenBuffer>() as u32,
            &mut written,
        )
    } == 0
    {
        return Err(io::Error::last_os_error()).context("Cannot read Windows IPC process user");
    }
    ensure!(
        written as usize >= size_of::<TOKEN_USER>(),
        "Incomplete Windows IPC identity"
    );
    // SAFETY: the successful TokenUser query keeps its SID inside this live buffer.
    unsafe { sid_text((*buffer.as_ptr()).user.User.Sid) }
}

pub(super) fn descriptor() -> Result<SecurityDescriptor> {
    let user = process_user_sid()?;
    // Explicit owner; protected DACL grants only LocalSystem and the process
    // user. Use the owned SDDL constructor shared by both pinned versions.
    let mut policy = format!("O:{user}D:P(A;;GA;;;SY)");
    if user != SYSTEM_SID {
        policy.push_str(&format!("(A;;GA;;;{user})"));
    }
    let policy = U16CString::from_str(policy).context("Cannot encode Windows IPC policy")?;
    let sd = SecurityDescriptor::deserialize(&policy).context("Cannot build Windows IPC policy")?;
    let (control, _) = sd.control_and_revision()?;
    ensure!(
        control & SE_DACL_PROTECTED != 0
            && sd
                .dacl()?
                .is_some_and(|(acl, defaulted)| !acl.is_null() && !defaulted),
        "Windows IPC requires an explicit, protected DACL"
    );
    Ok(sd)
}

#[cfg(test)]
#[test]
fn windows_pipe_policy_is_protected_and_account_scoped() -> Result<()> {
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};

    let sd = descriptor()?;
    let (owner, defaulted) = sd.owner()?;
    let user = process_user_sid()?;
    // SAFETY: the descriptor owns this SID and remains live throughout.
    let actual = unsafe { sid_text(owner.cast_mut()) }?;
    ensure!(!defaulted && actual == user, "Unexpected Windows IPC owner");

    // Ask Windows to canonicalize the owner too: a well-known SID can have
    // a short alias. Avoid printing the account SID even on test failure.
    let owner = sd.serialize(OWNER_SECURITY_INFORMATION, |s| s.to_string())??;
    let trustee = owner.strip_prefix("O:").context("Missing policy owner")?;
    let expected = if user == SYSTEM_SID {
        "D:P(A;;GA;;;SY)".to_owned()
    } else {
        format!("D:P(A;;GA;;;SY)(A;;GA;;;{trustee})")
    };
    let dacl = sd.serialize(DACL_SECURITY_INFORMATION, |s| s.to_string())??;
    ensure!(dacl == expected, "Unexpected Windows IPC access rules");
    Ok(())
}
