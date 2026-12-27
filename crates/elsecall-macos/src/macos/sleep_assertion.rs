//! Holding off this Mac's idle sleep with power assertions, as `caffeinate -i`
//! does. They need no administrator rights, `pmset -g assertions` shows them with
//! their reason, and macOS drops them when the process ends, however it ends. An
//! `exec` is not an end: it keeps them, with no way left to release them.
use elsecall_contract::failure::{Failure, Result};
use elsecall_scheduling::keep_awake::{Hold, SleepBlocker, Work};
use std::ffi::{CStr, c_char, c_void};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        kind: *const c_void,
        level: u32,
        name: *const c_void,
        id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        text: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

const UTF8: u32 = 0x0800_0100;
/// `kIOPMAssertionLevelOn`.
const ON: u32 = 255;
/// `kIOPMAssertPreventUserIdleSystemSleep`: the display may still sleep.
const NO_IDLE_SLEEP: &CStr = c"PreventUserIdleSystemSleep";
/// `kIOPMAssertNetworkClientActive`: also keeps a Mac on AC power up when it only
/// woke briefly, in "dark wake", where the first assertion has no effect.
const SERVING: &CStr = c"NetworkClientActive";
/// What `pmset -g assertions` and Activity Monitor show as the reason.
const REASON: &CStr = c"Elsecall has work running or waiting";

/// A Core Foundation string, released when dropped.
struct CfString(*const c_void);
impl CfString {
    fn new(text: &CStr) -> Option<Self> {
        // SAFETY: the text is NUL-terminated, and a null allocator is the default.
        let string = unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) };
        (!string.is_null()).then_some(Self(string))
    }
}
impl Drop for CfString {
    fn drop(&mut self) {
        // SAFETY: this owns the string's only reference here.
        unsafe { CFRelease(self.0) }
    }
}

/// A held assertion, released when dropped.
struct Assertion(u32);
impl Drop for Assertion {
    fn drop(&mut self) {
        // SAFETY: the ID came from IOPMAssertionCreateWithName and is released once.
        unsafe { IOPMAssertionRelease(self.0) };
    }
}

fn assert(kind: &CStr) -> Result<Assertion> {
    let refused = |detail: String| {
        Failure::new(
            "keep_awake_failed",
            format!("macOS did not hold off idle sleep{detail}."),
            "Work still runs; until this clears, keep this Mac from sleeping in System Settings.",
        )
    };
    let (Some(kind), Some(reason)) = (CfString::new(kind), CfString::new(REASON)) else {
        return Err(refused(String::new()));
    };
    let mut id = 0;
    // SAFETY: both strings live through the call and the ID pointer is valid.
    let status = unsafe { IOPMAssertionCreateWithName(kind.0, ON, reason.0, &mut id) };
    if status != 0 {
        return Err(refused(format!(" (IOKit status {status:#x})")));
    }
    Ok(Assertion(id))
}

/// Idle sleep, held off through macOS power management.
pub struct SleepAssertion;
impl SleepBlocker for SleepAssertion {
    fn hold(&self, work: Work) -> Result<Hold> {
        let awake = assert(NO_IDLE_SLEEP)?;
        Ok(match work {
            Work::Local => Box::new(awake),
            Work::Hosted => Box::new((awake, assert(SERVING)?)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kinds of assertion macOS lists for this process, in their order.
    fn listed() -> Vec<&'static CStr> {
        let output = std::process::Command::new("/usr/bin/pmset")
            .args(["-g", "assertions"])
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&output.stdout).into_owned();
        let owner = format!("pid {}(", std::process::id());
        [NO_IDLE_SLEEP, SERVING]
            .into_iter()
            .filter(|kind| {
                output.lines().any(|line| {
                    line.contains(&owner)
                        && line.contains(kind.to_str().unwrap())
                        && line.contains(REASON.to_str().unwrap())
                })
            })
            .collect()
    }

    #[test]
    fn macos_lists_a_hold_until_it_is_dropped() {
        assert!(listed().is_empty());
        let local = SleepAssertion.hold(Work::Local).unwrap();
        assert_eq!(listed(), [NO_IDLE_SLEEP]);
        let hosted = SleepAssertion.hold(Work::Hosted).unwrap();
        drop(local);
        assert_eq!(listed(), [NO_IDLE_SLEEP, SERVING]);
        drop(hosted);
        assert!(listed().is_empty());
    }
}
