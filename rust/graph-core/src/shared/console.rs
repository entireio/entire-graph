use std::os::windows::process::CommandExt;
use std::process::Command;

/// Share any existing console (including a windowless one) for Ctrl-C.
/// A detached host must suppress creation of a new window for each child.
pub(crate) fn hide_if_detached(cmd: &mut Command) {
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleProcessList(processes: *mut u32, count: u32) -> u32;
    }
    // A short buffer returns the required count, so one slot suffices.
    let mut pid = 0;
    // SAFETY: pid provides one writable DWORD for the duration of the call.
    if unsafe { GetConsoleProcessList(&mut pid, 1) } == 0 {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}
