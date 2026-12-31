pub mod intake;
use std::sync::Arc;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_feature_ports::compose::{
    BoundService, ServiceGraph, ServiceHandles, ServiceSlot, bind_service, open_service_graph,
    service_graph, service_handles,
};
use wefton_service::mcp_catalog::McpCatalog;

#[path = "../../../../testkit/src/slot_fixture.rs"]
mod full_slot_fixture;

pub fn bound_catalog(catalog: McpCatalog) -> (ServiceGraph, ServiceHandles) {
    let mut graph = service_graph(1).expect("create service graph");
    let handles = service_handles(&graph);
    bind_service(&handles, BoundService::Intake(Arc::new(catalog)))
        .expect("bind production catalog");

    full_slot_fixture::fill(&handles, Some(ServiceSlot::Intake));
    open_service_graph(
        &mut graph,
        &PlatformDeadline {
            operation_id: "intake-test".into(),
            phase: "open".into(),
            remaining_ms: 1,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    )
    .expect("open service graph");
    (graph, handles)
}

pub struct CaseOnPanic(pub &'static str);

impl Drop for CaseOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("failed case {}", self.0);
        }
    }
}
