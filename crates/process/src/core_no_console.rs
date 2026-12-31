const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn no_console_creation_flags(explicit_hide: Option<bool>) -> u32 {
    if cfg!(windows) && explicit_hide != Some(false) {
        CREATE_NO_WINDOW
    } else {
        0
    }
}

pub fn apply_no_console(command: &mut std::process::Command, explicit_hide: Option<bool>) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let flags = no_console_creation_flags(explicit_hide);
        if flags != 0 {
            command.creation_flags(flags);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = command;
        let _ = explicit_hide;
    }
}
