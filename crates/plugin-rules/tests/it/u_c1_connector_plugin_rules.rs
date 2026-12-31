use wefton_plugin_rules::manifest::{ManifestKind, connector_catalog};
#[test]
fn catalog_is_public_oauth_metadata() {
    let entries = connector_catalog();
    assert_eq!(entries.len(), 1);
    let c = &entries[0];
    assert_eq!(c.id, "perplexity.computer-mcp");
    assert_eq!(c.name, "Perplexity Computer MCP");
    assert_eq!(c.publisher, "Perplexity");
    assert_eq!(
        c.endpoint_url,
        "https://www.perplexity.ai/rest/computer/mcp"
    );
    assert_eq!(c.transport, "http");
    assert_eq!(c.auth, "provider_oauth_via_cli");
    assert_eq!(
        c.source_url,
        "https://docs.perplexity.ai/docs/getting-started/integrations/computer-mcp-server"
    );
    assert_eq!(
        c.terms_url,
        "https://www.perplexity.ai/en-GB/hub/legal/terms-of-service"
    );
    assert_ne!(ManifestKind::McpConnectorPlugin, ManifestKind::ToolPlugin);
}
