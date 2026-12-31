pub(crate) struct CaseOnPanic(pub(crate) &'static str);

impl Drop for CaseOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("failed case {}", self.0);
        }
    }
}
