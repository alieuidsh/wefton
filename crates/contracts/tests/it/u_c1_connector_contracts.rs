use wefton_contracts::proto_vocab::PluginCategory;
#[test]
fn connector_category_is_distinct() {
    assert_ne!(PluginCategory::McpConnector, PluginCategory::Tool);
}
