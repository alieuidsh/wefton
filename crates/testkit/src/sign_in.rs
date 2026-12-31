/// A stand-in for tests: no runtime is signed out.
pub struct NobodySignedOut;

impl wefton_execution_ports::runtime_sign_in::RuntimeSignInPort for NobodySignedOut {
    fn signed_out(&self, _: &str) -> bool {
        false
    }
}
