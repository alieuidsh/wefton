pub trait ForecastSource: Send + Sync {
    fn forecast(
        &self,
        _quota: &wefton_contracts::usage_records::QuotaIdentity,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageForecast,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub trait UnusedSource: Send + Sync {
    fn annotations(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_outcome_records::UnusedAnnotation>,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub trait PacingSource: Send + Sync {
    fn candidates(
        &self,
    ) -> Result<
        Vec<wefton_contracts::usage_outcome_records::PacingCandidate>,
        wefton_foundation::core_error::WeftonError,
    >;
}
