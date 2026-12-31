//! The system-call filter of every sandbox wefton builds, as the program bubblewrap
//! reads with `--seccomp`. There is one list; empty on an unsupported processor.
//! wefton 所有沙盒共用的系統呼叫過濾器；只有這一份清單，不支援的處理器上為空。

const LOAD: u16 = 0x20;
const JEQ: u16 = 0x15;
const JSET: u16 = 0x45;
const RET: u16 = 0x06;
const ARCH_OFFSET: u32 = 4;
const ARG0_LOW_OFFSET: u32 = 16;

#[cfg(all(target_endian = "little", target_arch = "x86_64"))]
const AUDIT_ARCH: u32 = 0xc000_003e;
#[cfg(all(target_endian = "little", target_arch = "aarch64"))]
const AUDIT_ARCH: u32 = 0xc000_00b7;

#[cfg(all(
    target_endian = "little",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub fn program() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut emit = |code: u16, jt: u8, jf: u8, k: u32| {
        bytes.extend(code.to_ne_bytes());
        bytes.extend([jt, jf]);
        bytes.extend(k.to_ne_bytes());
    };
    let deny = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;

    emit(LOAD, 0, 0, ARCH_OFFSET);
    emit(JEQ, 1, 0, AUDIT_ARCH);
    emit(RET, 0, 0, libc::SECCOMP_RET_KILL_PROCESS);
    emit(LOAD, 0, 0, 0);
    #[cfg(target_arch = "x86_64")]
    {
        emit(JSET, 0, 1, 0x4000_0000);
        emit(RET, 0, 0, libc::SECCOMP_RET_KILL_PROCESS);
    }

    for syscall in [
        libc::SYS_ptrace,
        libc::SYS_kexec_load,
        libc::SYS_kexec_file_load,
        libc::SYS_bpf,
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_pivot_root,
        libc::SYS_open_tree,
        libc::SYS_move_mount,
        libc::SYS_fsopen,
        libc::SYS_fsconfig,
        libc::SYS_fsmount,
        libc::SYS_fspick,
        libc::SYS_mount_setattr,
        libc::SYS_keyctl,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_setns,
    ] {
        emit(JEQ, 0, 1, syscall as u32);
        emit(RET, 0, 0, deny);
    }

    emit(JEQ, 0, 1, libc::SYS_clone3 as u32);
    emit(RET, 0, 0, libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32);
    emit(JEQ, 1, 0, libc::SYS_clone as u32);
    emit(JEQ, 0, 3, libc::SYS_unshare as u32);
    emit(LOAD, 0, 0, ARG0_LOW_OFFSET);
    emit(JSET, 0, 1, libc::CLONE_NEWUSER as u32);
    emit(RET, 0, 0, deny);
    emit(RET, 0, 0, libc::SECCOMP_RET_ALLOW);
    bytes
}

#[cfg(not(all(
    target_endian = "little",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
pub fn program() -> Vec<u8> {
    Vec::new()
}
