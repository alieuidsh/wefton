pub trait UsageRead: Send + Sync {
    fn snapshot(
        &self,
        _binding: &wefton_contracts::usage_records::UsageBinding,
    ) -> Result<
        wefton_contracts::usage_records::UsageReadSnapshot,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub trait ReadHealth: Send + Sync {
    fn candidates(
        &self,
    ) -> Result<
        Vec<wefton_contracts::usage_outcome_records::ReadHealthCandidate>,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub trait TokenSource: Send + Sync {
    fn snapshot(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::TokenSnapshot,
        wefton_foundation::core_error::WeftonError,
    >;
}
