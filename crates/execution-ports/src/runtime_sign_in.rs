/// Whether a runtime's sign-in is known to be gone. A state that cannot be
/// read is not "signed out": such a runtime counts as one that can work.
/// 執行環境是否確定已登出；讀不到登入狀態不算登出。
pub trait RuntimeSignInPort: Send + Sync {
    fn signed_out(&self, runtime_id: &str) -> bool;
}
