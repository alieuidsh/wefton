use crate::admission_token;

#[path = "u_n01_graph_owner_support/mod.rs"]
pub mod support;
use support::*;
use wefton_feature_ports::compose::close_service_graph;
#[path = "support/graph_forwarding_a.rs"]
mod graph_forwarding_a;
#[path = "support/graph_forwarding_b.rs"]
mod graph_forwarding_b;

#[test]
fn g_forwarding_scalar_arguments() {
    let (mut graph, h, owner) = ready();
    let checks = 0_usize;
    let (h, checks) = graph_forwarding_a::forwarding_scalar_part_a(h, &owner, checks);
    graph_forwarding_b::forwarding_scalar_part_b(h, &owner, checks);
    ok(close_service_graph(&mut graph, &deadline()));
}
