use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;

unsafe extern "C" {
    fn fcntl(fd: i32, command: i32, value: i32) -> i32;
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    assert_eq!(args.next().unwrap(), "--wefton-bwrap-exec");
    let fd: i32 = args.next().unwrap().to_str().unwrap().parse().unwrap();
    assert_eq!(args.next().unwrap(), "--");
    let executable = args.next().unwrap();
    let mut pipe = unsafe { std::fs::File::from_raw_fd(fd) };
    assert!(unsafe { fcntl(pipe.as_raw_fd(), 2, 1) } >= 0);
    pipe.write_all(&[1]).unwrap();
    let error = std::process::Command::new(executable).args(args).exec();
    let _ = pipe.write_all(&error.raw_os_error().unwrap_or(5).to_ne_bytes());
    std::process::exit(127);
}
